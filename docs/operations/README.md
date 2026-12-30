# Production operations

[Documentation](../README.md) · [简体中文](README.zh-CN.md)

For the Compose release use the [release commands](../quickstart.md#operate-the-host). The `./opensandbox` commands below target native installations. Run from the repository root on the installed Linux host. Preserve deployment state path, namespace and port overrides. Examples use host defaults. For containers check [Compose mappings](../compose.md).

## Shift checks

```sh
sudo ./opensandbox status
curl -fsS http://127.0.0.1:18789/controlz
curl -fsS http://127.0.0.1:18789/readyz
curl -fsS http://127.0.0.1:19090/api/v1/targets
curl -fsS http://127.0.0.1:19090/api/v1/alerts
df -h /
df -i /
```

Check each exit code. If controlz fails inspect API and database health. If only readyz fails check worker registration, heartbeats and pool connectivity. The [HA example](../ha.md) has no workers. With a test tenant create a sandbox, run a command, write and read a file and delete the sandbox. Record time, request ID and affected pool.

## Monitoring and alerts

Keep [host monitoring](../../deploy/monitor.sh) private. Grafana uses 13000, Prometheus 19090, Alertmanager 19093, node_exporter 19100 and the service exporter 19101. Both exporters serve /metrics. Check targets and scrape errors before trusting a quiet dashboard.

[Rules](../../deploy/monitor/rules.yml) run every five seconds with individual hold times. [Alertmanager](../../deploy/monitor/alertmanager.yml) posts firing and resolved events to /internal/alerts. After route changes verify both events and actual recipient delivery. Use an external probe for host outages.

- Missing samples or exporter failure — check dependencies and monitor-logs in the state directory. Treat missing data as unknown. For `OpenSandboxOncallDeliveryFailed` use another channel and inspect retries.
- `OpenSandboxWorkerStale` — heartbeat age exceeds 15 seconds. Check process, network and ownership lock before takeover. Heartbeat loss alone cannot prove termination.
- At least five 429s or three 5xx responses in the exported window — check quotas, queue and dependencies. Reconcile uncertain writes by request ID before retrying.

## Weekly capacity review

Compare peak CPU, memory, disk and slots with pool thresholds. Allow for one worker loss and simultaneous wakes. reservePercent restricts creation and prewarming while wake and expansion may use reserves. Check physical memory and free slots independently.

Investigate available memory below 10%, root free space below 5% or node space below 768 MiB. Check volume and checkpoint mounts separately. Reduce prewarming, add workers or expand storage. Preserve active checkpoint chains.

When a node reports memory pressure, use [Memory pressure and stateful migration](../pressure-management.md) to check thresholds, idle candidates, destination reservations and final ownership. A connection may drop during restore. Check command results before retrying.

## Safe maintenance

1. Follow the [scheduling API examples](../scheduling.md) as administrator. Probe the pool, verify spare capacity, inventory volumes and snapshots and read the current revision.
2. `POST /admin/api/nodes/{node}/drain` with revision, exact node ID in confirm and reason. Review paused, skipped and failed IDs. Wait for background jobs and retry with refreshed revision. Keep the node online until active work clears.
3. A pause can upload a checkpoint while the original worker retains ownership. Retain local disks for local resume. Before retiring a host verify complete remote checkpoints, matching recovery keys, same-pool destination and accessible mounts. Defer shutdown if recovery is uncertain.
4. Verify registration, pool connectivity and storage after restart. `PATCH /admin/api/nodes/{node}` with fresh revision, mode ready and reason. Verify resumed files, process state and new placement.

## Backup and restore

Set frequency by acceptable data loss. Check off-host copies daily. The [schema tool](../../deploy/recovery/postgres.sh) supports only local managed Compose dependencies and the default opensandbox database. Use a trusted archive on protected storage. Run restore only during a drill or recovery.

```sh
archive="/var/backups/opensandbox-$(date -u +%Y%m%dT%H%M%SZ)"
sudo bash deploy/recovery/postgres.sh backup "$archive"
```

Run this command only in an isolated restore drill. Check that `$archive` points to the intended backup first.

```sh
sudo bash deploy/recovery/postgres.sh restore "$archive"
```

The dump covers one schema. Restore checks directory owner and mode 0700, checksums, namespace and session.key fingerprint. It creates a new `opensandbox_restore_*` database, resets heartbeats and prints its name. Traffic stays on the original database.

Encrypt and back up keys separately. Preserve configuration, templates, work disks, volumes and complete [checkpoint chains](../incremental.md). For [image recovery](../distribution.md#upgrade-an-existing-pool), protect the publisher’s signing key and preserve the signed manifests, metadata, verification trees and content packs. Restoring an image cannot recover sandbox writes. Redis, external files and WAL are excluded. Use database-native backups and WAL retention for external PostgreSQL or point-in-time recovery. Coordinate writes for a consistent recovery point.

In isolation verify tenant boundaries, counts, quotas, fresh leases, files and process resume. Record actual data loss and recovery duration. Before cutover fence old writers, reconcile later writes and switch all replicas together. Retain the isolated original until acceptance.

## Upgrade and rollback

1. Save commit or digest, artifacts, configuration and schema version. Test migrations and backward compatibility on a restored copy. Back up before rollout.
2. Drain workers and remove the affected API from traffic. For manual source installs run `sudo ./opensandbox restart` from the selected release. For systemd deploy the tested binary first and use `sudo ./opensandbox systemd restart`. Schedule downtime on single hosts.
3. Repeat shift checks and verify checkpoint resume. Roll one unit at a time only for compatible mixed versions. Stop on failed readiness, rising errors or inconsistent state.
4. With compatible data redeploy the old release and configuration, restart and repeat checks before restoring traffic. For incompatible migrations freeze writes and follow the rehearsed recovery plan. Confirm acceptable data loss before cutover.
