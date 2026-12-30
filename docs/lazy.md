# How workers load template images

[Documentation](README.md) · [简体中文](lazy.zh-CN.md) · [Distribution settings](distribution.md) · [File sharing](implementation/distribution.md)

On the main branch, every template uses a signed read-only root. Clients keep using the template ID. The publisher accepts a Dockerfile, a Docker Hub image or an OCI layout. It uses `umoci` for temporary unpacking and signs a manifest for the ComposeFS metadata and EROFS packs. The worker verifies the manifest and uses dm-verity to check blocks on read. gVisor still starts from an OCI Runtime Bundle.

`OPENSANDBOX_DISTRIBUTION_MODE` controls when the worker fetches data. Both modes share identical files only within the same authorized scope. Each template keeps its own paths and permissions. Work disks, volumes and checkpoints stay separate.

**Workers load images on demand by default, even on a single host.** For example, Python can start once the interpreter and its libraries are available. The worker can read model data later. It mounts complete local packs directly. A single host can fetch missing blocks from MinIO. Multiple hosts can also use [peer transfers](distribution.md#optional-peer-network) to reduce origin traffic.

| Mode | When to use it | How the worker reads data |
| --- | --- | --- |
| `lazy` | Default on one or more hosts | Read missing blocks through NBD and dm-clone and fill the local copy in the background. |
| `local` | Explicit setting or offline enrollment without an origin | Verify complete packs before mounting. Fetch missing packs from the configured origin if available. No NBD or dm-clone required. |

Both modes need space for the full packs. See [host and disk checks](distribution.md#host-and-disk-checks) before changing modes.

## Which path did my worker use?

![Publication, loading and read verification](diagrams/layers.svg)

On the worker that ran the sandbox, load its [service settings](distribution.md#publish-and-inspect). Set `IMAGE` to the runtime `imageDigest` without `sha256:`. Use the workspace scope from the image report or `public` for an approved public image.

```bash
dir=${OPENSANDBOX_DISTRIBUTION_DIR:-${OPENSANDBOX_STATE:?}/distribution}
printf 'mode=%s\n' "${OPENSANDBOX_DISTRIBUTION_MODE:-lazy}"
bash deploy/distribution.sh check
findmnt -n -M "$dir/scoped/${SCOPE:?}/roots/${IMAGE:?}" -o TARGET,FSTYPE
```

Expect `overlay` in both modes. Check the scope, image and node under **Image distribution → Template images**. In `lazy` mode the mount may be ready while `cachedBytes < bytes`. A missing manifest, invalid signature or failed mount stops preparation. The worker never unpacks a runtime OCI copy to continue.

<a id="read-squashfs-on-demand"></a>

## Migrate a standalone shared image

Workers no longer mount standalone SquashFS or EROFS images from a shared drive. Retain the original verified OCI sources and digests. Follow the [migration steps](distribution.md#upgrade-an-existing-pool) on the publisher before starting or restoring old templates. The old shared file and pin alone cannot be used for migration.

## EROFS and first-command verification

[Import a test template](distribution.md#try-one-template). Time a command that checks the contents of a known file. Reading its size alone can succeed from metadata. To test offline reads, wait for complete cache coverage, [isolate the image sources](distribution.md#test-origin-outages-safely) and repeat in a fresh sandbox.

## Startup file read-ahead

On Linux 5.6 or newer, inotify tracks files opened in common boot directories. The worker keeps up to 64 in-memory profiles keyed by scope and image digest, with up to 64 files each. Concurrent starts of the same image share one sampling task. Restarting the worker clears it.

On later starts, up to four background tasks issue `fadvise` hints for at most 1 MiB per file and 8 MiB per start. Symlinks, special files and nested mounts are skipped. The kernel can ignore the hints. Set `OPENSANDBOX_IMAGE_PREFETCH=0` to disable read-ahead. This leaves the loading mode and warm pool unchanged.

## Verify on a disposable Linux host

Follow the [distribution test guide](../tests/distribution/README.md) for signed mounts, file reuse and interrupted downloads. Use a dedicated test bucket and database.

The [v2.0.0 shared-drive tests](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/v2.0.0/docs/lazy.md) used a local directory or MinIO with rclone. They checked first-command output, device reads and rejection of a damaged block. The [historical results](benchmarks.md) apply to that implementation only.
