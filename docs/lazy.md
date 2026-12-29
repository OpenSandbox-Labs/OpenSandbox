# How workers load template images

[Documentation](README.md) · [简体中文](lazy.zh-CN.md) · [Configure signed distribution](distribution.md) · [How file sharing works](implementation/distribution.md)

Choose how a worker gets the **read-only root filesystem** for a template. Sandbox clients keep using the same template ID. The worker resolves a specific runtime image digest for each build.

| Deployment | How a cold worker starts | What to provision |
| --- | --- | --- |
| Standard OCI (default) | Fetch the selected image if needed, then unpack the complete layout with `umoci`. | A local OCI layout or access to the configured object store. Budget for each image and its unpacked files. |
| Signed v2 distribution (opt-in) | Verify the manifest, metadata and hash trees, then mount and read missing blocks on demand. | A trusted publisher, a verification key and compatible Linux devices. Use [the operator guide](distribution.md) for setup and disk reservations. |
| Read-only shared filesystem (optional) | Mount one complete SquashFS or EROFS image from the share. The kernel reads and verifies blocks on access. | A read-only share, a trusted pin per image and the host tools below. Each version is built independently. |

To reuse identical files between templates, enable signed v2 distribution. Within one sharing scope, ComposeFS maps each template’s paths to file contents stored in immutable EROFS packs. The shared filesystem option below also supports EROFS, but produces a standalone image per version. Neither path stores sandbox work disks, mounted volumes, snapshots or checkpoints.

**When upgrading**, update workers that read images before updating publishers. New fallback images each have their own `oci/images/<digest>/` prefix. Workers read the old `oci/blobs/sha256/` layout only if the new manifest is absent. A missing or corrupt object in the new layout fails the load. Keep old objects until the last template and snapshot that needs them has migrated or expired. Budget for the transfer and disk space of each complete OCI copy separately from signed packs.

## Which path did my worker use?

![Template image loading paths](diagrams/layers.svg)

For a normal launch the worker tries signed distribution first when enabled and supported. If it is disabled, the host fails the initial capability check or no matching signed manifest exists, the worker can use its existing local root. If the local root is missing, the worker tries a configured shared filesystem mount before unpacking OCI. Builds that need a new OCI revision still require a complete layout.

A bad signature, an unexpected scope or digest, or an error reading a signed manifest stops preparation. A failure to mount the standalone shared image below can fall back to OCI. After a successful mount, read errors reach the caller. Check the worker logs and mount type before interpreting startup times.

On the worker, load the [service environment](distribution.md) and run this from its working directory. Set `IMAGE` to the runtime image digest without `sha256:` and `SCOPE` to the workspace scope or `public`.

```bash
root=".cache/images/${IMAGE:?}"
if [ -n "${OPENSANDBOX_DISTRIBUTION_DIR:-}" ]; then
  for scope in "${SCOPE:?}" public; do
    path="$OPENSANDBOX_DISTRIBUTION_DIR/scoped/$scope/roots/$IMAGE"
    findmnt -n -M "$path" -o TARGET,FSTYPE || true
    [ "$scope" != public ] || break
  done
fi
if ! findmnt -n -M "$root" -o TARGET,FSTYPE && [ -x "$root/bin/opensandbox-guest" ]; then
  printf 'OCI %s\n' "$root"
fi
```

An `overlay` mount under `scoped` identifies a signed root. A SquashFS or EROFS mount at `.cache/images/$IMAGE` comes from the standalone share. A local guest executable at that path without a mount indicates an unpacked image. Multiple copies can coexist. Use the worker logs and the scope for the actual launch to interpret the result.

## Read SquashFS on demand

Use a root shell in the publisher’s working directory. Install jq, umoci, squashfs-tools and cryptsetup-bin. Give only the publisher write access and mount the share read-only on workers. Build SquashFS and a dm-verity hash tree from trusted local OCI cache.

```sh
id=$(cat .cache/image)
bash deploy/lazy-image.sh .cache "$id" /mnt/shared
```

Distribute `.cache/lazy-pins/$id` to the same worker path over a separate trusted configuration channel. It binds the OCI digest to the root hash. Never load it directly from an untrusted share. Keep object storage configured, set `OPENSANDBOX_LAZY_DIR=/mnt/shared` and provide root mount permissions, loop, dm-verity, SquashFS, mount and veritysetup. The share must support loop backing files.

Cold workers locate the image by root hash, create a read-only verification device and mount at `.cache/images/$id`. The kernel verifies accessed data and metadata blocks. Share outages can block I/O. Configure mount timeouts and node removal procedures.

Each SquashFS version is built independently. Publication traffic may exceed the changed data size. Retain versions still in use. Drain instances and stop affected workers before `umount ".cache/images/$id"`. Deferred removal releases the verification device after its last reference.

## EROFS and first-command verification

For direct reads of uncompressed blocks, install erofs-utils on the publisher and enable EROFS in the worker kernel. Use the same shared storage and dm-verity configuration as above. Uncompressed images can require more shared space.

```sh
id=$(cat .cache/image)
bash deploy/lazy-image.sh .cache "$id" /mnt/shared erofs
```

The publisher creates `root.erofs` and `root.verity`. Distribute the `erofs:<root hash>` pin over the trusted channel described above. Only the local pin selects the filesystem. Omit the fourth argument or specify `squashfs` to publish a legacy bare hash for older workers. Changing a pin leaves existing mounts in place. Drain and unmount as described above before switching. EROFS mount failures fall back to full OCI. Corrupt reads after mounting fail in place.

The full test requires both filesystems and their image tools, the Rust toolchain, GNU coreutils, ldd, findmnt and `.cache/runsc` (or set `RUNSC` or install runsc on PATH). The first test below uses a local directory as the share and corrupts a block in a cold file. The default is three rounds per format. Each round creates a fresh verification device while retaining the host page cache. Timing runs from starting the mount fixture until gVisor exits after running `/bin/cat /hot`. It includes mounting and runtime startup and teardown, excluding compilation, publication, scheduling and API time. The test checks command output, absence of a worker OCI layout, fewer bytes read from the dm device than the image size, and rejection of the corrupted cold file. Device counters exclude hash tree traffic and do not measure cross-host traffic. Nearest-rank p50 and p99 on small samples are for regression testing only.

## Startup file read-ahead

On Linux 5.6 or newer, the worker can use inotify to learn which files open in common boot directories during startup. It keeps up to 64 profiles in memory, each with at most 64 files. The key is the image digest, plus the sharing scope for signed images. Concurrent starts can contribute to one profile. Restarting the worker clears it.

On later starts, up to four background tasks issue `fadvise` hints for at most 1 MiB per file and 8 MiB per start. Symlinks, special files and nested mounts are skipped. The kernel can ignore the hints. Set `OPENSANDBOX_IMAGE_PREFETCH=0` to disable this optimization. This setting leaves image distribution and the warm pool unchanged.

## Verify on a disposable Linux host

Follow the [deployment guide](quickstart.md) and install the source test dependencies. Run these checks as root. The storage suite uses a temporary MinIO container. The last command also requires rclone, FUSE and EROFS tools.

```bash
LAZY_ROUNDS=10 bash tests/lazy-image.sh
bash tests/image-prefetch.sh
LAZY_SDK_TEST=s3 LAZY_ROUNDS=10 bash tests/registry-minio.sh
```

The last test uploads the image and verification tree to MinIO, remounts the read-only object store each round, creates a sandbox with the official E2B SDK and checks command output. It records client latency, device reads and object response bytes separately. Preparing the object store mount, building the image and warming a pool are outside the timed request. Set `LAZY_SDK_TEST=1` to exercise the mount with a local directory instead. See [benchmarks](benchmarks.md).
