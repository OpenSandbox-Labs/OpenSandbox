# Operating a sandbox fleet

[Home](../README.md) · [Documentation](README.md) · [简体中文](platform.zh-CN.md)

The local installer starts one gVisor worker. The options below are independent. Start with an isolated workspace and run the corresponding checks before changing a live deployment.

## Network access

[Network policy](networking.md) covers native TCP and UDP, DNS zones, bandwidth and connection limits, and HTTP credential injection. A direct socket never passes through the credential proxy. Keep destinations requiring credentials off the direct allowlist.

To expose a read-only HTTP endpoint inside one workspace, set `network.workspaceServices` to `true` for both sandboxes. Add the service port to the destination's `network.allowedPorts`. Through the built-in HTTP proxy, GET `http://services.sandbox.internal/` for the directory and GET `http://<sandboxID>.sandbox.internal:<port>/path` for a running service. The directory is scoped to the caller's workspace. Responses are limited to 1 MiB and 15 seconds. This is an HTTP proxy namespace, not a general-purpose DNS server. See [private service tests](../tests/private-network.mjs).

## Templates and clients

Use the [SDKs](../sdk/README.md) with a local endpoint or the HTTPS URL of a remote deployment. [Coding](../examples/coding_agent.py) and [browser](../examples/browser_agent.py) examples run against the same API. The console lets a workspace share a recipe without publishing its environment variables, private images or volumes. Import a recipe, launch a test session, then direct a fraction of new sessions to a candidate version. Pin a version to bypass the rollout. [Rollout checks](../tests/catalog-rollout.mjs) exercise withdrawal and isolation.

For a private image use the [workspace import workflow](docker-images.md). The administrator command `sudo ./opensandbox template-import --rootfs /absolute/path/to/layout example linux/amd64` is for a trusted OCI layout approved for public use. It registers a node-wide alias and uses the `public` scope on a configured [distribution publisher](distribution.md). The importer adds the guest runtime and preserves the image command. The application runs unprivileged and can exit while the guest stays up. The [recipe collection](../deploy/templates/) contains Dockerfiles.

[Isolated builds](template-builds.md) require a dedicated rootless builder and a working scan and signing pipeline. Enable the API and consumer with `OPENSANDBOX_ONLINE_BUILD=1` and a digest-pinned `OPENSANDBOX_BUILD_BASE`. Run `./opensandbox template-builder` separately as root in the configured server environment. Online jobs accept restricted Dockerfiles and text files, not arbitrary host build contexts. A failed scan stops publication.

## Checkpoints and maintenance

Configure a shared artifact endpoint and bucket. On each worker in the recovery pool, set `OPENSANDBOX_RECOVERY_KEY_FILE` to the absolute path of a private file containing the same 64 hex digits. The worker user must own the file and only that user may access it. Image signing keys and bucket credentials cannot substitute for this recovery key. Set `OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS=300` to request a recovery point every five minutes. The minimum is 30 seconds. Capture briefly pauses the session. Busy jobs defer capture. Up to three points are retained. Set `OPENSANDBOX_ARCHIVE_AFTER_SECONDS` to a positive value to evict verified local checkpoint caches after a long pause. The remote checkpoint still expires with its session.

Administrators can use the [recovery example](../tests/recovery-points.mjs) to capture, select a retained point by Unix time, or drain a worker with migration. Migration pauses and restores on another eligible worker. It requires spare capacity, compatible resources and a common recovery domain. Sessions with external mounts or node-local inputs are excluded. Changes after the selected point are lost. Never replay a write whose outcome is unknown. PostgreSQL leases limit concurrent ownership, but cannot power off an isolated host.

Set `OPENSANDBOX_JUICEFS_ROOT` to an existing absolute JuiceFS mount on each worker. Volumes remain node-scoped and single-owner. [The storage test](../tests/juicefs.sh) checks remounting and authenticated checkpoint cloning on a reflink-capable filesystem. Snapshot quota uses logical MiB, independent of physical deduplication. Online artifact GC only considers old orphaned snapshot objects. Shared chunks still require [offline collection](incremental.md).

## Scheduling and elasticity

For an explicit pool, each API replica reads membership directly from PostgreSQL using the indexed `nodes.pool` column. Cross-pool placement uses local Roaring bitmaps to narrow candidates by region and image. Incremental heartbeat reads refresh candidates every two seconds. Full reconciliation runs every 30 seconds. PostgreSQL locks and rechecks a reservation before admitting it. A missing index or exhausted candidate set falls back to the authoritative query. [Scheduling](scheduling.md) describes allocation and packing.

Operators set separate CPU, memory and disk overcommit caps per pool. As PSI for each resource rises from 60% to 90%, the corresponding excess above physical capacity falls linearly to zero for new admissions. [Memory pressure policy](pressure-management.md) can restrict admission earlier and migrate or pause eligible idle sessions. The worker applies [local scaling thresholds](../src/resize.rs) and cooldown independently.

The pool view shows a five-minute projection, effective limits and settled CPU-hours and GiB-hours below the configured ceiling. This difference is not a currency estimate. The exporter can POST a capacity request to `OPENSANDBOX_WORKER_PROVIDER_URL` over HTTPS, optionally authenticated by `OPENSANDBOX_WORKER_PROVIDER_TOKEN`. The provider must deduplicate requests, recheck current capacity and drain state, and perform provisioning or release. The platform does not purchase machines itself.

## Worker identity

Set `OPENSANDBOX_WORKER_MTLS` to a directory or symlink in the API and worker environments. Use a dedicated CA bundle in `ca.pem`. API clients read `client.pem` with the client chain and private key. Workers read `server.pem` and `server.key`. Include the registered DNS name or IP in the server SAN. Local CLI readiness checks also require the client identity and a loopback SAN. Restrict key access to the owning service.

For rolling rotation, publish both CA roots, rotate leaf pairs, then retire the previous root. Replace the directory symlink atomically at each step. New connections load the changes. Existing tunnels can finish with the old identity. Never send private keys to a sandbox. [Rotation test](../tests/worker-mtls.sh).

## Event partitions and availability

Event history defaults to 16 local PostgreSQL partitions. Buckets 16 through 31 can isolate hot workspaces. Other tables stay in the control database. For a remote event partition, provision the [destination](../deploy/shards/remote.sql), then configure postgres_fdw, a TLS-verified server and a least-privilege user mapping on the source. Run [attach.sql](../deploy/shards/attach.sql) in a maintenance window. It locks the parent and requires an empty destination.

Run each operation in its own transaction under the workspace schema. Replace the example workspace ID. The switch verifies row contents, and writes continue to both copies until finish. Use rollback instead of finish to restore the old route. Copy and verification can block writes to that workspace. A remote outage can affect aggregate queries. FDW does not provide distributed two-phase commit.

```sql
SELECT move_events('workspace-id','start',16);
SELECT move_events('workspace-id','copy');
SELECT move_events('workspace-id','verify');
SELECT move_events('workspace-id','switch');
SELECT move_events('workspace-id','finish');
```

Run `bash tests/event-shards-fdw.sh` to exercise this on two disposable PostgreSQL servers. See [replica deployment](ha.md) and [endurance exercises](endurance.md).
