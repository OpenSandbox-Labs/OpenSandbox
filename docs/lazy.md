# Worker image distribution

[Home](../README.md) · [Documentation](README.md) · [简体中文](lazy.zh-CN.md)

We chose [EROFS](https://docs.kernel.org/filesystems/erofs.html) to reuse the read-only directory, dm-verity verification and runsc launch path. OCI remains the interchange format. This avoids adding a [Nydus](https://github.com/dragonflyoss/nydus) daemon or an [eStargz](https://github.com/containerd/stargz-snapshotter) snapshotter. We did not benchmark the alternatives.

Remote workers normally use object storage and umoci. Add shared storage for startup before the entire image downloads. The scheduler pins the OCI manifest digest on both paths.

## Reuse OCI layers across versions

![Architecture](./diagrams/layers.svg)

The publisher checks SHA-256 objects, uploads missing layers and configs, then publishes the manifest. At first use or prewarming the worker reads the manifest and looks up digests under `.cache/oci-blobs/sha256`. Verified hits are hard-linked into the version's OCI directory. Missing or corrupt blobs download into temporary files and replace cache entries atomically after verification. Both directories require hard-link support on the same filesystem.

Keep large dependencies in stable base layers. Overlay small file changes in new layers to transfer only the new layer, config and manifest. Repacking one large layer changes its digest and forces retransmission. Existing layouts are never automatically imported. Monitor persistent node cache space and inodes. Standard OCI unpacking requires all referenced layers first.

Install Node.js, Rust, tar and umoci on Linux and run as root from the checkout.

```sh
node tests/incremental-image.mjs
```

The test generates an 8 MiB random file and a version file, then replaces only the version file. Real publish and pull code uses a local HTTP storage substitute. Counts include PUT and GET bodies and exclude HEAD, headers and TLS. Version two must transfer exactly three new objects under 64 KiB total in each direction. Both unpacked layouts must be correct and share a base layer inode. Cloud authentication and throughput remain untested.

## Read SquashFS on demand

Install jq, umoci, squashfs-tools and cryptsetup-bin on the publisher. Give only the publisher write access and mount the share read-only on workers. Build SquashFS and a dm-verity hash tree from trusted local OCI cache.

```sh
id=$(cat .cache/image)
bash deploy/lazy-image.sh .cache "$id" /mnt/shared
```

Distribute `.cache/lazy-pins/$id` to the same worker path over a separate trusted configuration channel. It binds the OCI digest to the root hash. Never load it directly from an untrusted share. Keep object storage configured, set `OPENSANDBOX_LAZY_DIR=/mnt/shared` and provide root mount permissions, loop, dm-verity, SquashFS, mount and veritysetup. The share must support loop backing files.

An unpacked local cache takes precedence. Cold nodes locate the image by root hash, create a read-only verification device and mount at `.cache/images/$id`. The kernel verifies accessed data and metadata blocks. Building new tags still requires a complete OCI layout. Missing configuration, device creation failure or mount failure falls back to OCI. After mounting, read and verification failures propagate to callers to prevent live filesystem swaps. Share outages can block I/O. Configure mount timeouts and node removal procedures.

Each SquashFS version is built independently. Publication traffic may exceed the changed data size. Retain versions still in use. Drain instances and stop affected workers before `umount ".cache/images/$id"`. Deferred removal releases the verification device after its last reference.

Run `bash tests/lazy-image.sh` as Linux root with the required kernel features. The test corrupts a middle block in a random cold file. Mounting and hot reads must succeed while the cold read fails. A local directory simulates shared storage, so cross-host transfer volume remains unmeasured.

## EROFS and first-command verification

For direct reads of uncompressed blocks, install erofs-utils on the publisher and enable EROFS in the worker kernel. Use the same shared storage and dm-verity configuration as above. Uncompressed images can require more shared space.

```sh
id=$(cat .cache/image)
bash deploy/lazy-image.sh .cache "$id" /mnt/shared erofs
```

The publisher creates `root.erofs` and `root.verity`. Distribute the `erofs:<root hash>` pin over the trusted channel described above. Only the local pin selects the filesystem. Omit the fourth argument or specify `squashfs` to publish a legacy bare hash for older workers. Changing a pin leaves existing mounts in place. Drain and unmount as described above before switching. EROFS mount failures fall back to full OCI. Corrupt reads after mounting fail in place.

The full test requires both filesystems and their image tools, the Rust toolchain, GNU coreutils, ldd, findmnt and `.cache/runsc` (or set `RUNSC` or install runsc on PATH). Run `LAZY_ROUNDS=10 bash tests/lazy-image.sh` as Linux root. The default is three rounds per format. Each round creates a fresh verification device while retaining the host page cache. Timing runs from starting the mount fixture until gVisor exits after running `/bin/cat /hot`. It includes mounting and runtime startup and teardown, excluding compilation, publication, scheduling and API time. The test checks command output, absence of a worker OCI layout, fewer bytes read from the dm device than the image size, and rejection of the corrupted cold file. Device counters exclude hash tree traffic. Nearest-rank p50 and p99 on small samples are for regression testing only.

## Worker caches and read-ahead

OCI layers with identical digests already share a local blob. Mount each source directory read-only on the destination worker. Keep tenants out of these directories. These settings are independent.

| Worker setting | Behavior |
| --- | --- |
| `OPENSANDBOX_BLOB_PEERS=/mnt/a/oci-blobs:/mnt/b/oci-blobs` | Mount each source worker’s `.cache/oci-blobs`. On a local miss, use the verified manifest to check sizes and digests of peer layers and configs. The manifest still comes from object storage. |
| `OPENSANDBOX_OCI_PEER_EXPORT=1` | The source retains an extra copy of newly distributed application archives with mode 0600 when space permits. Budget for the extra disk usage. |
| `OPENSANDBOX_OCI_PEERS=/mnt/a/oci:/mnt/b/oci` | Mount each source’s runtime `worker/<node>/oci` directory. The destination first checks workspace authorization and requires a recorded archive digest. |
| `OPENSANDBOX_IMAGE_PREFETCH=0` | Disable file read-ahead, which is enabled by default. |

Use colon-separated absolute paths configured by the operator. A miss, unsafe link, checksum failure or three-second timeout falls back to object storage. Operators provision these mounts and grant read access only to trusted workers. There is no automatic peer discovery.

On Linux 5.6 or newer, the worker observes file opens in common boot directories with inotify during a cold start. It keeps up to 64 files per digest and 64 digests in memory. Restarting the worker clears the history. Concurrent opens on the same version can contribute to the same profile. On later starts, up to four background tasks issue fadvise hints for at most 1 MiB per file and 8 MiB per start. Symlinks, special files and nested mounts are skipped. The kernel can ignore these hints.

## Verify on a disposable Linux host

Follow the [deployment guide](quickstart.md) and install the source test dependencies. Run these checks as root. The storage suite uses a temporary MinIO container. The last command also requires rclone, FUSE and EROFS tools.

```bash
node tests/incremental-image.mjs
bash tests/image-prefetch.sh
LAZY_SDK_TEST=s3 LAZY_ROUNDS=10 bash tests/registry-minio.sh
```

The last test uploads the image and verification tree to MinIO, remounts the read-only object store each round, creates a sandbox with the official E2B SDK and checks command output. It records client latency, device reads and object response bytes separately. Preparing the object store mount, building the image and warming a pool are outside the timed request. Set `LAZY_SDK_TEST=1` to exercise the mount with a local directory instead. See [benchmarks](benchmarks.md).
