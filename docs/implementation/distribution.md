# How a sandbox reads a shared image

[Manage image distribution](../distribution.md) · [Worker image loading options](../lazy.md) · [简体中文](distribution.zh-CN.md)

## Files, packs and blocks

Template A contains a 1 GiB read-only model at `/models/base.bin`. Template B moves it to `/opt/base.bin`, changes its owner and edits a few lines of Python. An agent using B runs `python --version` first and opens the model later.

**B can reuse the model’s bytes while keeping its own path, owner and permissions**. This requires a matching file in a verified pack on the same publisher and in the same sharing scope. In `lazy` mode a cold worker can start Python before the model finishes downloading. Sharing disk contents and sharing memory pages have different requirements.

The [scope](../../src/distribution.rs) for a private template is the SHA-256 of the workspace ID. Operator-approved public images use the separate `public` scope. The service checks access before preparing the image. Knowing a digest or a scope string grants no permission.

| Unit | Identity | What it means for the example |
| --- | --- | --- |
| Template version | Sharing scope and runtime image digest | A and B have distinct manifests and directory trees. Use the `imageDigest` returned by OpenSandbox because import can add runtime components. |
| Nonempty regular file | SHA-256 of its contents | The model has the same digest in both trees even with different paths, owners and permissions. |
| EROFS pack | SHA-256 of the entire pack | One pack can hold many files. Templates can reference the same immutable pack. The worker coalesces downloads by pack within a scope. |
| Data block | Offset within a pack, verified in 4 KiB units | Reading a few bytes fetches the relevant windows. A network request can cover many blocks. |

### What changes when you publish B

1. The [builder](../../src/builds/image.rs) verifies the OCI input and unpacks it into a temporary directory with `umoci`. The [file scanner](../../src/distribution/build.rs) records paths, types, permissions, owners and content references. It records directories and symbolic links separately and never follows image symlinks into host files.
2. The publisher uses mkcomposefs to build B’s metadata image. The new path points to the original model digest. If the original pack and hash tree are still valid in the same scope, only new files need a new pack. On a replacement publisher, the builder can reconstruct missing file indexes from fully cached, mounted EROFS packs referenced by a signed manifest. Scanning and hashing still cost time. The savings come from avoiding redundant packing, storage and transfers.
3. The [publisher](../../src/distribution/trust.rs) signs a v2 manifest with Ed25519. When object storage is configured, it uploads missing metadata, packs and verification trees before publishing the manifest. The signature binds the scope, runtime image digest, metadata digest, pack lengths and digests, tree digests and root hashes. Workers verify it with an independently configured public key.

Suppose the original pack holds both the model and A’s old code. B still references the whole pack, although its directory tree points only to the new code. After a full download the old bytes still occupy disk. Keep data from different authorization scopes in separate packs. The builder targets 2 GiB per pack, allowing one larger file in a pack of its own. If a version would exceed 256 packs it keeps the packs that save the most bytes and regroups smaller matches. Changing even one byte of the model creates a new file digest. The publisher packs the entire changed file unless the new digest already exists. This is why small edits to one large archive can still be costly.

## How the worker selects B

The [runtime](../../src/distribution.rs) checks local manifests for the workspace and then `public`. If neither exists locally, it looks up the workspace manifest and then the public one in configured object storage. If neither scope has a signed image, preparation fails. A bad signature, unexpected scope or origin error also stops preparation. Older images require [migration](../distribution.md#upgrade-an-existing-pool).

A separately approved [application package](../../src/oci.rs) mounts at `/app` and optionally `/deps`. Its [signed view](../../src/oci/views.rs) binds the workspace, manifest and ordered directory descriptions. The [worker](../../src/oci/distribution.rs) requires this view even on resume. Revoking approval blocks new starts, clones and preheating. A session already delivered retains its descriptor for resume. Sessions with a separate application mount do not support cross-worker checkpoint migration. Only the publisher can convert an approved legacy archive into a signed view.

## Reading the model in B

| Event | What happens on the host |
| --- | --- |
| Resolve the path | The worker mounts the ComposeFS metadata image as EROFS. OverlayFS gets names and attributes from that layer and resolves content by digest in data-only layers. |
| Start the interpreter | In `lazy` mode the worker fetches the interpreter, libraries and other startup data as needed. Looking up the model’s size does not read the whole file. Metadata, verification trees and read-ahead still cost bandwidth. |
| Read model bytes | On a host page-cache miss, EROFS maps the file offset to blocks in a pack. dm-verity checks the result. `local` reads the requested blocks from a complete pack on disk. In `lazy` mode dm-clone uses a bitmap to select local data or a read-only NBD source. |
| Write to `/home/user` | The sandbox writes to its selected [volume](../volumes.md). The read-only root and packs stay unchanged. Mounted volumes retain their own access rules. |

[ComposeFS](https://github.com/containers/composefs) defines how to encode path attributes and external data references in a filesystem image. Linux [OverlayFS](https://docs.kernel.org/filesystems/overlayfs.html) resolves those references. In a mount option such as `lowerdir=meta::pack0::pack1`, the double colons introduce data-only layers. A directory listing inside the sandbox does not expose the digest-named files in a pack.

Two sandboxes reading the same underlying read-only file on one worker can reuse the same host file pages. The kernel can evict those pages. Adding up process RSS can count a shared mapping more than once. A disk deduplication ratio tells you little about RAM savings. Decoded Python objects, anonymous heaps and private dirty pages consume memory separately. The [page-sharing test](../../tests/distribution/sharing.mjs) measures read-only mappings.

## Where missing blocks come from

The mount path is the same on one host and across a cluster. In the default `lazy` mode, the worker maps complete local packs directly through dm-verity. Only missing packs need NBD and dm-clone mappings. Enabling peer transfers changes where the worker can fetch missing blocks.

Choosing `local` makes the worker fetch any missing packs from the origin and verify their full length and digest before mounting. Set `OPENSANDBOX_DISTRIBUTION_MODE=local` when running the standalone `distribution mount` command. It cannot serve on-demand reads after it exits.

In `lazy` mode the host [transfer service](../../src/distribution/transport/fetch.rs) handles range requests. Different windows can come from different sources concurrently. For a single window the worker tries eligible sources in order.

1. Try available local data. When peer delivery is enabled, rotate among authorized workers with complete copies according to the window offset. A serving worker can read directly from its verified local pack.
2. Public packs can also use the local Dragonfly proxy to retrieve pieces from peers or seeds. Private packs skip the proxy cache. Work disks, volumes, credentials, snapshots, checkpoints and process memory stay outside this path. See [session recovery](runtime.md) for their lifetimes.
3. If policy allows it, fall back to S3-compatible storage within the cluster’s concurrency and bandwidth budgets. When all sources fail, a read of missing data fails. The application can retry after service returns. OpenSandbox will not replay an application command.

Peers communicate over a dedicated WireGuard network. [Direct requests](../../src/distribution/transport/proof.rs) also need proof of node identity and authorization. A digest alone grants no access. [Transfer verification](../../src/distribution/transport/verify.rs) checks blocks against the hash tree. The kernel verifies reads again through [dm-verity](https://docs.kernel.org/admin-guide/device-mapper/verity.html). On a signature error check the trust root and artifacts before retrying. Keep verification enabled.

## When can you disconnect the image source?

In `lazy` mode [dm-clone](https://docs.kernel.org/admin-guide/device-mapper/dm-clone.html) can read regions before they have been copied locally. A foreground read might leave only cached pages. **A successful read does not prove the region is durable.** The [device manager](../../src/distribution/devices.rs) disables automatic kernel hydration. The worker copies aligned windows within its resource budget and records progress. If all sources disappear before a region is copied, a later read can fail after page eviction.

A fully copied pack still needs a final digest check. Progress can stay 4096 bytes short during verification. Once the check passes, the worker switches the underlying mapping to the local disk, keeps the verification device and mount in place, disconnects the read-only source and publishes a hard link to the local pack. Dragonfly’s temporary pieces may occupy extra disk until its separate garbage collection runs.

On each target node, check `cachedBytes == bytes` for the expected image under `nodes[].stats.images[]` in the admin API. Then isolate image sources and peers in a disposable environment. Create a new sandbox, read the contents and verify their digest. Rebooting a host also requires its boot image. The control plane and checkpoint operations that use object storage still need their own services.

## Measure the difference between versions

Keep both versions in the same scope on one worker. Load the service environment as described in the [operator guide](../distribution.md), install jq and set `SCOPE` to the exact sharing scope. Set `A` and `B` to runtime image digests without the `sha256:` prefix. Run this read-only Bash command from the service directory. It compares local manifests without downloading the model.

```bash
set -o pipefail
./target/debug/opensandbox distribution status |
  jq -es --arg scope "${SCOPE:?}" --arg a "${A:?}" --arg b "${B:?}" '
    def version($v):
      [ .[] | arrays | .[] | select(.scope == $scope and .image == $v) ]
      | if length == 1 then .[0].packs else error("expected one local manifest per version") end;
    version($a) as $old | version($b) as $new |
    ($old | map(.id)) as $known |
    [ $new[] | select(.id as $id | $known | index($id) == null) ] as $delta |
    {sharedPacks: (($new | length) - ($delta | length)),
     newPacks: ($delta | length), newPackBytes: ($delta | map(.bytes) | add // 0)}
  '
```

If A uses pack P and B references P plus a new 8 MiB pack Q, expect `sharedPacks=1`, `newPacks=1` and `newPackBytes=8388608`. This measures the change in referenced pack bytes. It excludes build inputs, metadata, verification trees and proxy storage. Actual download volume can be smaller if another template already cached Q. The `distribution status` command lists local manifests. Use the admin API for background progress.

[Reproduce the measurements](../../tests/distribution/README.md) · [v2.0.0 samples](../benchmarks/distribution-v2.0.0.json) · [Manage caching and bandwidth](../distribution.md)
