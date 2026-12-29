# How a sandbox reads a shared image

[Enable image distribution](../distribution.md) · [OCI layer reuse](../lazy.md) · [简体中文](distribution.zh-CN.md)

## Files, packs and blocks

Template A contains a 1 GiB read-only model at `/models/base.bin`. Template B moves it to `/opt/base.bin`, changes its owner and edits a few lines of Python. An agent using B runs `python --version` first and opens the model later.

Does publishing B store another copy of the model? How much data must reach a cold worker before Python can start? Which pages can two running sandboxes share? Follow the file through a deployment with signed distribution enabled. The standard OCI path remains available separately.

| Unit | Identity | What it means for the example |
| --- | --- | --- |
| Template version | Sharing scope and runtime image digest | A and B have distinct manifests and directory trees. Use the imageDigest returned by OpenSandbox because import can add runtime components. |
| Nonempty regular file | SHA-256 of its contents | The model has the same digest in both trees even with different paths, owners and permissions. |
| EROFS pack | SHA-256 of the entire pack | One pack can hold many files. Templates can reference the same immutable pack. The worker coalesces downloads by pack within a scope. |
| Data block | Offset within a pack, verified in 4 KiB units | Reading a few bytes fetches the relevant windows. A network request can cover many blocks. |

### What changes when you publish B

1. The [builder](../../src/builds/image.rs) verifies the OCI image and unpacks it with umoci. The [file scanner](../../src/distribution/build.rs) records paths, types, permissions, owners and content references. It records directories and symbolic links separately and never follows image symlinks into host files.
2. The publisher uses mkcomposefs to build B’s metadata image. The new path points to the original model digest. The publisher looks for verifiable packs and indexes in the same scope. It removes the matching model from the set of files to pack and puts the new code in a new pack. Scanning and hashing still cost time. The savings come from avoiding redundant packing, storage and transfers.
3. The [publisher](../../src/distribution/trust.rs) writes the metadata, packs and verification trees to object storage before publishing the Ed25519-signed manifest. The signature binds the scope, runtime image digest, metadata digest, pack lengths and digests, tree digests and root hashes. Workers verify it with an independently configured public key.

Suppose the original pack holds both the model and A’s old code. B still references the whole pack, although its directory tree points only to the new code. After a full download the old bytes still occupy disk. Keep data from different authorization scopes in separate packs. The builder targets 2 GiB per pack, allowing one larger file in a pack of its own. If a version would exceed 256 packs it keeps the packs that save the most bytes and regroups smaller matches. Changing even one byte of the model creates a new file digest.

## Reading the model in B

| Event | What happens on the host |
| --- | --- |
| Resolve the path | The worker mounts the ComposeFS metadata image as EROFS. OverlayFS gets names and attributes from that layer and resolves content by digest in data-only layers. |
| Start the interpreter | The worker fetches the interpreter, libraries and other startup data as needed. Looking up the model’s size does not read the whole file. Metadata, verification trees and read-ahead still cost bandwidth. |
| Read model bytes | On a host page-cache miss, EROFS maps the file offset to blocks in a pack. dm-verity checks the result. Below it, dm-clone uses a bitmap to choose the local destination or the read-only NBD source. |
| Write to the workspace | The read-only root and packs stay unchanged. Each sandbox has its own working disk, processes and writable state. |

[ComposeFS](https://github.com/containers/composefs) defines how to encode path attributes and external data references in a filesystem image. Linux [OverlayFS](https://docs.kernel.org/filesystems/overlayfs.html) resolves those references. In a mount option such as `lowerdir=meta::pack0::pack1`, the double colons introduce data-only layers. A directory listing inside the sandbox does not expose the digest-named files in a pack.

Two sandboxes reading the same underlying read-only file on one worker can reuse the same host file pages. The kernel can evict those pages. Adding up process RSS can count a shared mapping more than once. A disk deduplication ratio tells you little about RAM savings. Decoded Python objects, anonymous heaps and private dirty pages consume memory separately. The [page-sharing test](../../tests/distribution/sharing.mjs) measures read-only mappings.

## Where missing blocks come from

The host [transfer service](../../src/distribution/transport/fetch.rs) handles range requests. Different windows can come from different sources concurrently. For a single window the worker tries eligible sources in order.

1. Try available local data. When peer delivery is enabled, rotate among authorized workers with complete copies according to the window offset. A serving worker can read directly from its verified local pack.
2. Public packs can also use the local Dragonfly proxy to retrieve pieces from peers or seeds. Private packs skip the proxy cache. Workspace disks, credentials, checkpoints and process memory stay outside this path.
3. If policy allows it, fall back to S3-compatible storage within the cluster’s concurrency and bandwidth budgets. When all sources fail, a read of missing data fails. The application can retry after service returns. OpenSandbox will not replay an application command.

Peers communicate over a dedicated WireGuard network. [Direct requests](../../src/distribution/transport/proof.rs) also need proof of node identity and authorization. A digest alone grants no access. [Transfer verification](../../src/distribution/transport/verify.rs) checks blocks against the hash tree. The kernel verifies reads again through [dm-verity](https://docs.kernel.org/admin-guide/device-mapper/verity.html). On a signature error check the trust root and artifacts before retrying. Keep verification enabled.

## When can you disconnect the image source?

[dm-clone](https://docs.kernel.org/admin-guide/device-mapper/dm-clone.html) can read regions before they have been copied locally. A foreground read might leave only cached pages. **A successful read does not prove the region is durable.** The [device manager](../../src/distribution/devices.rs) disables automatic kernel hydration. The worker copies aligned windows within its resource budget and records progress. If all sources disappear before a region is copied, a later read can fail after page eviction.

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

If A uses pack P and B references P plus a new 8 MiB pack Q, expect `sharedPacks=1`, `newPacks=1` and `newPackBytes=8388608`. The total excludes metadata, verification trees and proxy storage. Actual download volume can be smaller if another template already cached Q. The `distribution status` command lists local manifests. Use the admin API for background progress.

[Reproduce the measurements](../../tests/distribution/README.md) · [Raw samples](../benchmarks/distribution-v2.0.0.json) · [Manage caching and bandwidth](../distribution.md)
