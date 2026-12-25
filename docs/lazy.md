# Worker image distribution

[Home](../README.md) · [Documentation](README.md) · [简体中文](lazy.zh-CN.md)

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
