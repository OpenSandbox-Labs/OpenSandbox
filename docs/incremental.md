# Incremental checkpoints and shared block inventory

[Home](../README.md) · [Documentation](README.md) · [简体中文](incremental.zh-CN.md)

Upgrade all recovery nodes first. Enable S3 artifact storage and set `OPENSANDBOX_INCREMENTAL=1` on uploaders. Disabling it affects future writes only. Published indexes are detected via `blocksV1` in the database. Older binaries cannot read them.

Local archives remain full v4 files. Remote archives use 1 MiB stream chunks. Identical plaintext chunks under the same key, source instance and component type share sealed objects. The store can observe repetitions within this scope. Each capture still archives everything and reads local ciphertext. Offset changes and key rotation reduce reuse. Component `blocks` and `reused` count all blocks and HEAD hits respectively, including the authenticated final block. Restoration verifies object digests and authentication tags. HEAD alone cannot verify contents.

This block inventory covers checkpoints and named snapshots. [Signed image distribution](distribution.md) reuses immutable files within a scope. Its image packs are outside this inventory.

## Offline garbage collection

Proceed only when **one database namespace exclusively owns one artifact bucket**. Stop if another deployment, backup or old version depends on it, references remain unreconciled after database restoration, listings lack strong consistency or exclusive writes cannot be guaranteed. The tool cannot detect external references. Never set separate expiry policies on shared blocks.

1. Stop APIs, workers, background jobs and direct bucket writers. Drain uploads and wait until the last heartbeat is over 120 seconds old. Keep PostgreSQL and object storage online. Use the deployment's OPENSANDBOX_DATABASE_URL, OPENSANDBOX_NAMESPACE, OPENSANDBOX_ARTIFACT_ENDPOINT, OPENSANDBOX_ARTIFACT_BUCKET and artifact credentials. Run the service binary from the matching source build or release directory. Exclusive PostgreSQL table locks prevent online access during inventory.
2. Verify the bucket and namespace before declaring exclusive scope. This example uses the defaults. Run read-only inventory first and inspect objects, count and bytes.

```sh
export OPENSANDBOX_GC_EXCLUSIVE=opensandbox/opensandbox
./target/debug/opensandbox artifact gc
```

3. After review, supply the returned plan digest. The tool locks tables again, reads all sessions and named snapshots, validates index digests and lengths, lists every object page and compares plans. Only unreferenced archive components, manifests and blocks/v1 chunks last modified over 24 hours ago qualify. Unknown object names are preserved.

```sh
./target/debug/opensandbox artifact gc --apply "$PLAN_SHA256"
./target/debug/opensandbox artifact gc
```

Active workers, pending named snapshots, missing referenced objects, corrupt indexes or changed plans block execution. The tool compares ETags via HEAD and sends If-Match on deletion. Some MinIO versions ignore conditional deletion headers. Exclude external writers throughout. Completed deletions survive interruption. Resolve failures and rerun inventory. Historical object versions and deletion markers remain. Removing one generation deletes only its index and manifest. Budget for shared blocks until offline collection.
