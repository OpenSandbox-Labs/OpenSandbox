# Distribute signed images on demand

[Documentation](README.md) · [简体中文](distribution.zh-CN.md)

**The main branch requires signed images.** A new installation prepares them automatically. Workers on one or more hosts default to [on-demand reads](lazy.md) (`lazy`). They read complete packs from local disk, fetch missing blocks from MinIO or S3 and fill the cache in the background. Multiple hosts can also share data over P2P. E2B clients keep using the template ID. For the published v2.0.0 release, see its [opt-in setup](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/v2.0.0/docs/distribution.md).

| Goal | Shortest path |
| --- | --- |
| Try one host | [Check the host and disk](#host-and-disk-checks) → [check the publisher](#one-host) → [try one template](#try-one-template). Use the built-in MinIO service without a peer network. |
| Share images across hosts | Start with one host, [share the S3 origin](#multiple-workers-with-an-s3-origin) and [enroll workers](#install-a-packaged-worker). For peer transfers, set up the [dedicated network](#optional-peer-network) before packaging. |
| Use an existing pool or template | [Check the upgrade steps](#upgrade-an-existing-pool) → [migrate an existing image](#publish-and-inspect) → [preheat a worker](#operate-the-pool). |

**Check the result** under **Operations → Image distribution → Template images**. Match the node, scope and digest. [Check the worker](lazy.md#which-path-did-my-worker-use) for an `overlay` mount and run a command in a new sandbox. Full cache coverage requires `cachedBytes == bytes`. [Troubleshoot missing reports or mounts](#troubleshooting)

## Choose the deployment

Use one build across the pool. To try the main branch on a dedicated Ubuntu 24.04 x86-64 host, [build from source](compose.md). Drain workloads before changing modules, switching modes or restarting workers. Run host commands in a root shell.

### Host and disk checks

- **Reserve disk space** for the full size of each distinct missing pack. In `lazy` mode allow an additional 16 MiB per clone bitmap. Include verification trees, metadata, logs, daemon caches and work disks. Allow extra space on the publisher for build inputs and temporary unpacking.
- **Create the cache directory** on a local filesystem with `fallocate`, hard links and direct I/O. The worker user must own the directory. Set mode `0700` and use an absolute path without commas, colons, backslashes or newlines.
- **Check kernel support** for loop, dm-verity, EROFS and OverlayFS. Test data-only lower layers, `metacopy` and `redirect_dir` with a real mount. Only `lazy` needs NBD (256 devices, `max_part=0`), dm-clone, nbd-client and nbdkit with its curl plugin. Installation uses apt. A publisher missing `mkcomposefs` also downloads ComposeFS sources.

<details>
<summary>Allow for temporary Dragonfly copies</summary>

Fragments and a partially downloaded pack can coexist, briefly consuming nearly twice the pack size. Worker daemons check every 15 seconds and can evict tasks after 90 idle seconds. Continued access extends retention. Seeds check every minute and retain tasks for six hours. Allow free space beyond each daemon’s 20 GB threshold. The console cleans unreferenced worker packs. The daemon cleans fragments. Check both paths in one `du` invocation to avoid counting hard links twice.

```bash
volume=$(docker volume inspect opensandbox-dfdaemon --format '{{.Mountpoint}}')
du -sh /var/lib/opensandbox/distribution/scoped "$volume"
```

</details>

### One host

The installer prepares the tools and an Ed25519 key pair on the publisher. Back up `/etc/opensandbox/distribution.key` securely, keep it on the publisher with mode `0600` and distribute only `distribution.pub` to workers. If only the public key remains, restore the original private key.

Upgrades preserve an explicit `local` setting. Before switching to `lazy`, [check the dependencies](#host-and-disk-checks) and drain the worker. Reserve `127.0.0.1:65111` on each host for the worker’s loopback read service. Keep this port private.

The [host settings](configuration/host.md) control `OPENSANDBOX_DISTRIBUTION_MODE` and `OPENSANDBOX_DISTRIBUTION_DIR`. The directory defaults to `$OPENSANDBOX_STATE/distribution` from source and `/var/lib/opensandbox/distribution` in a packaged installation. Load the [publisher environment](#publish-and-inspect) for these checks. On an existing source publisher with missing dependencies, run `bash deploy/distribution.sh publisher` in that environment first.

```bash
uname -r
bash deploy/distribution.sh check
df -h "${OPENSANDBOX_DISTRIBUTION_DIR:-${OPENSANDBOX_STATE:?}/distribution}"
curl -fsS --retry 20 --retry-connrefused --retry-delay 2 http://127.0.0.1:18790/readyz
curl -fsS http://127.0.0.1:18789/readyz
```

### Multiple workers with an S3 origin

**Standard releases** use local MinIO. [SSH enrollment](#install-a-packaged-worker) forwards the origin to `127.0.0.1:39000` on each remote worker. Keep the signing key on the publisher. Remote workers receive only the public verification key for signatures. Never give tenants access to the system bucket.

<details>
<summary>Use an independent S3 origin or provision a verifier manually</summary>

| Where | Setup or check |
| --- | --- |
| Publisher and workers | Set `OPENSANDBOX_ARTIFACT_ENDPOINT` to an HTTPS origin without the bucket path. Use the same system bucket in `OPENSANDBOX_ARTIFACT_BUCKET`. Standard Compose fixes the internal endpoint and bucket. The [environment file](configuration/host.md) cannot switch them to an external origin. |
| Access and credentials | Supply `artifact-access` and `artifact-secret` via `OPENSANDBOX_CONFIG_DIR` or the state directory. Verify publisher writes and Range GET responses with status 206, the correct `Content-Range` and length. |
| Manual verifier | Set `OPENSANDBOX_REMOTE_WORKER=1` and the intended mode, then run `bash deploy/distribution.sh install`. Supply the directory and public key paths to the worker. Deliver `distribution.pub` separately and verify its fingerprint. Keep private keys off this host. |

</details>

### Install a packaged worker

On the control host, add one worker at a time. Replace the example address and verify the SSH host identity. The command reads `/etc/opensandbox/opensandbox.env`. With S3, `worker-add` defaults to `lazy` unless you set `OPENSANDBOX_DISTRIBUTION_MODE=local` for complete packs. Without an artifact endpoint the package carries complete signed built-in images and requires `local`. For peer transfers, [prepare the network](#optional-peer-network) before choosing the command below.

For **origin-only access**, run the following command.

```bash
sudo opensandbox-release worker-add 192.0.2.10 ubuntu
```

**With peer transfers**, run this instead. Matching entries in the environment file override proxy, zone and link speed supplied on the command line.

```bash
sudo env OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001 \
  OPENSANDBOX_DISTRIBUTION_ZONE=zone-a OPENSANDBOX_LINK_MBPS=1000 \
  opensandbox-release worker-add 192.0.2.10 ubuntu
```

The package contains a public key and service credentials. Use a protected channel and never print the archive stream. The remote settings go in `/opt/opensandbox-worker/.state/artifacts.env`. The installer sets up dependencies and starts dfdaemon when the proxy is configured.

<details>
<summary>Install an unpacked worker manually and check its service</summary>

On Ubuntu 24.04 x86_64 with systemd and cgroup v2 CPU, memory and PID controllers, the SSH workflow runs the following command as root after unpacking. For manual installation, supply your own node ID, pool ID, local worker port, local forwarded PostgreSQL and Redis ports, namespace and region in that order. The control host must maintain the tunnels separately.

```bash
cd /opt/opensandbox-worker
bash deploy/worker-install.sh "$NODE" "$POOL" "$PORT" "$PGPORT" "$REDISPORT" "$NAMESPACE" "$REGION"
systemctl is-active opensandbox-worker
journalctl -u opensandbox-worker -n 30 --no-pager
```

</details>

### Optional peer network

Use a separate manager and at least two workers, with a trusted Dragonfly cluster for each pool and zone. Install Docker, Compose v2, wireguard-tools and nftables. The installer does not create the WireGuard network.

<details>
<summary>Configure WireGuard, the manager and worker proxies</summary>

1. Choose a private `/24` that does not overlap Docker, management or sandbox routes. The installer drops traffic to this subnet outside the tunnel. Assign each peer a unique `/32`.

| Host | wg-osb | AllowedIPs (one peer per entry) |
| --- | --- | --- |
| Manager | 10.42.0.1/24 | 10.42.0.2/32, 10.42.0.3/32 |
| Worker A | 10.42.0.2/24 | 10.42.0.1/32, 10.42.0.3/32 |
| Worker B | 10.42.0.3/24 | 10.42.0.1/32, 10.42.0.2/32 |

2. Configure `/etc/wireguard/wg-osb.conf` (mode `0600`) on each host with a unique local key and the interface address above. Give each peer its own section with a verified public key, reachable UDP endpoint and individual `/32`. Allow tunnel UDP traffic only between participating hosts.
3. Put only `MANAGER_IP=10.42.0.1` in `/etc/opensandbox/p2p.env` on each host. Adapt all addresses together. Set `OTHER_TUNNEL_IP` to another member’s tunnel address. Start the tunnel and check the route on every host. Confirm recent handshakes after sending traffic.

```bash
systemctl enable --now wg-quick@wg-osb
ip -4 -o addr show dev wg-osb
ip route get "${OTHER_TUNNEL_IP:?}"
wg show wg-osb latest-handshakes
```

4. Run `sudo bash deploy/distribution.sh cluster` on the manager for the manager, scheduler and two seeds. Manual workers need `sudo bash deploy/distribution.sh peer` for dfdaemon. Packaged workers run it automatically. Allow TCP 65003, 8002, 4010/4015 and 4020/4025 on the manager and TCP 4000/4005 and 65112 on workers only inside the tunnel. Keep 65001 and 65111 local.
5. Set `OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001` on participating workers. Set `OPENSANDBOX_DISTRIBUTION_ZONE` to distinguish zones within a region. The region is the default. Restart and check **Image distribution**. A WireGuard tunnel alone does not register a peer.

</details>

## Try one template

Confirm a signing publisher is accepting [image imports](docker-images.md) in the test pool. Verification-only workers cannot publish templates. Set `OPENSANDBOX_URL` and securely supply the workspace `E2B_API_KEY` to the CLI.

```bash
opensandboxctl import-image my-python python:3.12-slim --options '{"memoryMB":512}' --wait
```

1. Wait for `ready`. Under **Sandbox templates → Docker images → Imports**, save `templateID` and `imageDigest`. Guest injection can change the runtime digest from the one in the registry.
2. Create a sandbox with that `templateID` using an [E2B client](guides/e2b.md). Run `/usr/local/bin/python --version`, then `/usr/local/bin/python -c "import ssl; print(ssl.OPENSSL_VERSION)"`. Record the sandbox ID, pool and time to the first verified output.
3. Match the scope, digest, node and cache progress in **Image distribution → Template images**. [Check mounts](lazy.md#which-path-did-my-worker-use) on the worker that ran the sandbox. Expect `overlay` at `scoped/<scope>/roots/<image>`. Reading a missing file can stall while it downloads.
4. Delete the sandbox and repeat on the same worker with the same build and warm pool settings. An import trial can warm the publisher. Use another worker without a local copy for cold reads. Preheating an image reserves no running sandbox.

## Upgrade an existing pool

1. **Retain the old sources.** Drain the pool, stop writes and back up PostgreSQL, keys, worker state and object storage. Inventory the runtime digests for active templates, rollback versions, snapshots and paused sessions. Retain original OCI layouts and approved application archives.
2. **Migrate on the publisher.** Use the new binary and retain any existing signing key. For a first-time publisher, let the installer create the key pair. For each scope and digest, [verify existing signed images or migrate missing ones](#publish-and-inspect). Migrate any approved application packages before revoking access. A new worker cannot start or restore an unsigned image.
3. **Verify before cleanup.** Run the same build on the controller and workers. In one pool [preheat](#operate-the-pool), create a sandbox with the old template ID, check a known file, restore a paused session and clone a retained snapshot. Check `/app` and `/deps` where applicable. Keep the old sources until all dependent versions and restore paths pass and rollback no longer needs them. Migration never deletes them. Remove obsolete sources manually.

When upgrading from v1.9, E2B code keeps its existing template ID. For the native Go SDK, update both the dependency and imports to `github.com/OpenSandbox-Labs/OpenSandbox/sdk/go/v2`. See [SDK installation](../sdk/README.md).

## Publish and inspect

New builds and imports publish automatically. For upgrades, choose the migration command by artifact type. The service enforces workspace access. Scope hashes cannot protect data from an untrusted host administrator.

| Check | What it confirms |
| --- | --- |
| `distribution verify` | Verifies the signed manifest, scope, image, metadata and hash trees without downloading every pack. |
| `distribution verify-packs` | Checks all referenced local packs against their signed sizes and digests. Run after the full download. |
| `distribution status` | Lists signed manifests on the local disk. |
| [Preheat task](#operate-the-pool) marked `succeeded` | The mount is ready on the target worker. Check cache progress separately for a complete download. |

<details>
<summary>Publisher environment</summary>

Run as root with the new build and the same service state, namespace, ports, storage credentials and signing keys. For **source Compose**, start in the repository root and use the default state directory below. Native installations use `$PWD/.state` and their own storage settings.

```bash
set +x
export OPENSANDBOX_STATE="$PWD/.state/compose-worker"
export OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:${OPENSANDBOX_ARTIFACT_PORT:-19000}
export OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
```

For a **packaged installation** with this feature, use its configuration instead.

```bash
cd /opt/opensandbox/current
set +x
set -a
source /etc/opensandbox/opensandbox.env
set +a
export OPENSANDBOX_STATE=${OPENSANDBOX_STATE:-/var/lib/opensandbox/compose-worker}
export OPENSANDBOX_DISTRIBUTION_DIR=${OPENSANDBOX_DISTRIBUTION_DIR:-/var/lib/opensandbox/distribution}
export OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:${OPENSANDBOX_ARTIFACT_PORT:-19000}
export OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
```

</details>

**Runtime image.** Use the original workspace ID as `TEAM_ID` and the trusted runtime `imageDigest` as `IMAGE` (64 lowercase hex digits, no `sha256:`). Check ownership against the original template or snapshot. Do not use a registry tag or `sourceDigest`. Keep `umoci` and both signing and verification keys on the publisher.

Migration first checks for a signed manifest in the specified scope. For unsigned images it reads the original `.cache/oci/$IMAGE` layout or the original bucket under `oci/images/<digest>/blobs/sha256/`. Packaged publishers link `.cache/oci` to `/var/lib/opensandbox/oci`. Only a missing per-image manifest allows the older `oci/blobs/sha256/` prefix. It never mixes sources. Restore missing or corrupt inputs before retrying.

Hash the workspace ID without a trailing newline. Only for operator-approved public images, replace the first line with `SCOPE=public`. Never publish private data there.

```bash
SCOPE=${TEAM_ID:+$(printf %s "$TEAM_ID" | sha256sum | cut -d' ' -f1)}
./target/debug/opensandbox distribution migrate "${SCOPE:?}" "${IMAGE:?}"
./target/debug/opensandbox distribution verify "$SCOPE" "$IMAGE"
./target/debug/opensandbox distribution status
```

For an existing signed image, start with `distribution verify`. Once `cachedBytes == bytes` on the target worker, run `./target/debug/opensandbox distribution verify-packs "$SCOPE" "$IMAGE"` there and check the [actual mount](lazy.md#which-path-did-my-worker-use).

**Approved application package.** For a package mounted at `/app` and optionally `/deps`, use the owning workspace ID and the package manifest digest from `GET /console/artifacts` in that workspace. Set `MANIFEST` to its 64 hex digits. The command adds the required prefix.

```bash
./target/debug/opensandbox oci-migrate "${TEAM_ID:?}" "sha256:${MANIFEST:?}"
```

Keep the workspace approval active. The publisher needs the service’s PostgreSQL and Redis connections, `worker.key`, `session.key` and the matching archive in PostgreSQL or the original bucket. If the archive is missing, reimport the original layout with `./target/debug/opensandbox oci-import "$TEAM_ID" "sha256:$MANIFEST" /absolute/path/to/original-layout`. Use the returned `scope` and `image` to inspect the signed view. The package manifest digest and the view’s image digest differ.

<details>
<summary>Verify and list local manifests on an enrolled worker</summary>

Set the same `SCOPE` and `IMAGE` on the target. Keep the SSH tunnel up and load that worker’s settings in a root shell. Distribute the public key separately from the bucket. The worker checks the metadata digest, pack lengths, digests and root hashes against the trusted manifest.

```bash
cd /opt/opensandbox-worker
set +x
set -a
source .state/artifacts.env
set +a
export OPENSANDBOX_STATE="$PWD/.state" OPENSANDBOX_REMOTE_WORKER=1
./target/debug/opensandbox distribution verify "${SCOPE:?}" "${IMAGE:?}"
./target/debug/opensandbox distribution status
```

</details>

## Operate the pool

Go to **Operations → Image distribution** (`/admin/distribution`). Both `admin` and `ops` can inspect this page. Only `admin` can make changes.

| Task | Where to act | Check |
| --- | --- | --- |
| Preheat | **Node cache → Preheat image**. Enter the scope and digest. | Match the ID in **Transfer tasks**. `queued` means accepted and `succeeded` means the mount is ready. Check worker logs for failures. |
| Wait for the full image | Find the node, scope and digest under **Template images**. | Require a healthy report from the last 15 seconds. Wait for `cachedBytes == bytes` and check pack IDs in `stats.packs` before [testing offline access](#test-origin-outages-safely). |
| Pause or resume downloads | Use the pause or resume action under **Node cache**. | Manual pauses persist. Foreground reads can still fetch missing blocks. `resume` clears the manual flag only. |
| Clear unused cache | Drain sessions, then select a scope and digest under **Template images**. | Referenced packs remain. A cleanup request at node level without an image or scope targets the whole node. |
| Set bandwidth or peer access | **Pool policies → Edit policy** | Saving a full policy replaces automatic selection. To prevent peer transfers, save `p2p` and `uploads` as `false` before adding workers. Local reuse stays enabled. |

<details>
<summary>Query, preheat or change bandwidth with the admin API</summary>

Install jq. Set `BASE` to the HTTPS control URL and supply a short-lived administrator `SESSION` securely. Query first and select `NODE` and `POOL` from the response.

```bash
set +x
api() {
  printf 'x-opensandbox-session: %s\n' "${SESSION:?}" | curl -fsS -H @- -H 'Content-Type: application/json' "$@"
}
url="${BASE:?}/admin/api/distribution"
api "$url" | jq '{pools,nodes,commands}'
```

This request starts preheating. Use `IMAGE` and `SCOPE` from [publication](#publish-and-inspect). Check the returned task ID and the target image’s cache progress.

```bash
body=$(jq -nc --arg image "${IMAGE:?}" --arg scope "${SCOPE:?}" '{action:"preheat",$image,$scope}')
api "$url/nodes/${NODE:?}" -d "$body"
api "$url" | jq '.commands'
api "$url" | jq --arg node "$NODE" --arg scope "$SCOPE" --arg image "$IMAGE" '
  .nodes[] | select(.id == $node) | .stats.images[]?
  | select(.scope == $scope and .image == $image)
  | {image, scope, cachedBytes, bytes, sharedBytes, addedBytes, packIds}'
```

Run the following write only to change the bandwidth budget. Save and review the original policy first. `PUT` replaces the complete policy. This example preserves the other fields and sets the background share to 20%.

```bash
policy=$(api "$url" | jq -ce --arg id "${POOL:?}" '.pools[] | select(.id==$id) | .policy') &&
  api -X PUT "$url/pools/$POOL" -d "$(jq '.backgroundPercent=20' <<<"$policy")"
```

For a node `POST`, send only `action` set to `stop` or `resume` to pause or resume. For targeted eviction, send `clean` with both `image` and `scope`. Without `OPENSANDBOX_ARTIFACT_ENDPOINT`, workers skip automatic image eviction and reject `clean` to protect the only local copy.

</details>

### When workers share data

In `local` mode the worker fetches missing full packs directly from the origin within its bandwidth and concurrency limits. It can serve its verified local packs to authorized peers when uploads are enabled. Disabling `originFallback` can prevent a cold worker from fetching missing data.

| Condition | Behavior |
| --- | --- |
| No saved policy | At least two `ready` workers in one pool and zone must report distinct tunnel addresses and heartbeats for their current instances within 15 seconds. The pool then enables P2P and uploads automatically. Both turn off when this condition disappears. A single worker defaults to off. |
| Direct source | Same pool, same private `/24`, uploads allowed and heartbeat and report within 15 seconds. Cross-zone access defaults off and requires both sides to agree. List distinct same-pool node IDs in `seeds` to prioritize them. |
| Missing blocks in `lazy` | Try verified local content, then authorized peers in rotation, then Dragonfly for public packs only, then an origin Range request. Private packs bypass the proxy. `originFallback` defaults on. Turning it off can cause missing reads to fail. Manifests and metadata may still use the origin. |

<details>
<summary>Direct transfer authorization, clock skew and policy expiry</summary>

Different windows can use different sources. `maxSources` defaults to 4, accepts 1–16 and allows at most 16 sequential direct attempts per window.

Both direct transfers and the public proxy require the worker proxy setting and the dedicated tunnel. A direct source must report a complete verified pack in the same scope. Both workers must also have a matching signed manifest for that pack. Each request binds both worker instances, the signed manifest, path, range and timestamp. Keep clocks synchronized within 15 seconds. A stale policy (over 45 seconds) disables worker peer transfers. Origin access still depends on the last fallback setting, PostgreSQL and the object store.

</details>

### Which reads take precedence?

<details>
<summary>Compare foreground reads, read-ahead, background copying and replication</summary>

These levels describe scheduling in `lazy` mode. A worker counts active operations across the process. It cannot assign every NBD request to a particular sandbox or guarantee strict preemption.

| Priority | Work | Behavior |
| --- | --- | --- |
| P0 | Running sandbox awaits data | During call, connect, browser, pause or snapshot, background copying runs at one quarter budget. New hot-file advice and proactive replica work wait. |
| P1 | New sandbox starts | During start, background copying runs at half budget unless P0 is active. Both foreground paths bypass the copy queue and favor 256 KiB windows when direct sources exist. |
| P2 | Previous startup files | Best-effort in-process profiles per scope and image. The worker advises the kernel to read up to 64 files, 1 MiB each and 8 MiB total. Set OPENSANDBOX_IMAGE_PREFETCH=0 to disable. |
| P3 | Complete the local copy | One paced queue rotates between packs and can read four 256 KiB chunks concurrently per step. Verification and local cutover precede sharing. |
| P4 | Other templates expected soon | Cache rules select replicas. New replication jobs yield to active starts, commands and pressure. Existing transfers may continue. There is no prediction of an agent’s next template. |

Placement can favor cached or shared packs, hot files and same-zone suppliers and penalize a long queue. Eligibility, pool constraints and resource admission still apply. Manual preheat prepares a mount separately.

</details>

### Budget and pressure

| Setting | Default and range | Effect |
| --- | --- | --- |
| `OPENSANDBOX_LINK_MBPS` | 1000 Mbps, integer 1–1000000 | Worker pacing basis. Without an override, pressure sampling uses reported interface speeds where available. |
| `uploadPercent`, `maxUploads` | 20% (1–100), 8 (1–64) | Direct uploads share 25 MB/s at the default link speed. |
| `backgroundPercent` | 30% (1–100) | Background copies share 37.5 MB/s by default. Foreground reads bypass the queue. Actual throughput depends on load. |
| `OPENSANDBOX_ORIGIN_CONCURRENCY`, `OPENSANDBOX_ORIGIN_MIBPS` | 32 concurrent requests, 512 MiB/s, both positive integers | PostgreSQL coordinates the global origin Range budget. Set the same values on each worker. |
| `cpuPercent`, `networkPercent`, `diskPercent` | 80%, 75%, 80% (1–100 each) | Thresholds can pause background copying, preheating and peer transfers. Disk capacity pressure can trigger cleanup. I/O pressure alone cannot. |

Check `effective.reasons` if tasks stay queued. A manual pause, draining, memory pressure or migration can also limit background work. Foreground reads may still use the origin.

<details>
<summary>Dragonfly rate limits, firewall rules and upgrades</summary>

Each daemon limits uploads to 64 MB/s, downloads to 128 MB/s and origin traffic to 32 MB/s. The worker renews a 45-second nftables lease on `wg-osb`. Disabling uploads or stopping distribution blocks other nodes from reading the local proxy cache once the policy takes effect. If the worker disappears, transfers stop at lease expiry and cached bytes stay on disk. The tunnel caps combined peer port traffic including protocol overhead. The manager and seeds can still serve their public caches.

The public proxy uses `schedulingPolicy: always`. With the default `auto` mode, a 4 MiB range can bypass the scheduler. After upgrading, drain each worker and rerun `bash deploy/distribution.sh peer` to refresh the rule and firewall. Keep these ports off shared networks.

</details>

## Follow a read and diagnose failures

[How a sandbox reads a shared image](implementation/distribution.md) · [Reproduce the multi-host tests](../tests/distribution/README.md) · [v2.0.0 samples](benchmarks/distribution-v2.0.0.json)

### Troubleshooting

| Symptom | Check first | Action |
| --- | --- | --- |
| No report or mount | Load the worker environment and run `bash deploy/distribution.sh check`. Check the public key and signed index. | [Migrate older images](#upgrade-an-existing-pool) or restore trusted artifacts. If `lazy` lacks `/dev/nbd255`, schedule a reboot after installation. Never unload active modules. |
| Tasks stay queued | Last report, `effective.reasons` and [resource thresholds](#budget-and-pressure) | Resolve the restriction. `resume` clears only manual pauses. |
| Out of space | Free space and inodes on the cache disk | Pause background work and new placement. Clean by scope and digest. Manual cleanup can remove idle default images. Active sessions, shared packs and concurrent mounts can prevent reclamation. |
| Stuck clone | `dmsetup status`, `journalctl -k` and worker logs | Polling can reconnect a disconnected NBD source. Free unused images or add capacity if devices run out. Never force-detach a device, remove bitmaps or unload active modules. |
| Signature, mount or read error | Isolate the node. Compare public key fingerprints, scope, digest, origin objects and kernel logs. | A signed mount failure stops preparation. Drain the node and restore trusted content before clearing unused copies and preheating. Never bypass verification or delete mounted files manually. |
| Slow reads | Report age, queue, disk space, WireGuard handshakes, dfdaemon and origin Range access | [Compare transfer counters](#account-for-transfers). After a restart, verify recovery with `status` and a command in a fresh sandbox. |

**To change modes**, drain the worker. Before switching from `lazy` to `local`, finish outstanding downloads or evict unused partial mounts through the console. On a packaged publisher, set the mode in `/etc/opensandbox/opensandbox.env`, run `release=$(sudo readlink /opt/opensandbox/current)` and then `sudo opensandbox-release install "${release##*/}"` to update dependencies and systemd. [Verify the mount](lazy.md#which-path-did-my-worker-use). Removing the cache setting restores its default path. Both modes require a valid signature.

<details>
<summary>How mounts and low-space cleanup work</summary>

The publisher maps file paths to content hashes in ComposeFS metadata, reuses packs within a scope and stores new data in read-only EROFS packs. Objects under `distribution/v2/<scope>/` precede the signed manifest. OverlayFS connects the metadata to pack contents. dm-verity checks blocks against the signed roots. In `lazy` mode dm-clone copies missing regions from a read-only NBD source to local storage. The worker serves Range reads via loopback and can finish copying in the background. Sandbox writes remain private.

Private images use a scope derived from the workspace ID. Public images use a separate scope. Work disks, mounted volumes, snapshots and [session checkpoints](implementation/runtime.md) are outside the image cache. Failed disk reservations remove only new files for the affected pack. Valid partial downloads remain. With an S3 origin, each pass under capacity pressure attempts to evict at most one unpinned image. It skips manifests changed in the last 120 seconds and protects default and desktop images.

</details>

### Check an incremental build

Change one file and publish a second version on the same publisher in the same scope. Keep both versions on one worker and compare `nodes[].stats.images[].packIds`. Sum the manifest sizes of packs present only in B to measure the increment from A to B. See the [manifest comparison](implementation/distribution.md).

<details>
<summary>When packs can be reused and how to read cache metrics</summary>

When replacing a publisher, mount A and wait for full download before building B. The builder can rebuild a missing file index from the verified local pack. Changing one byte changes the whole file digest. Unchanged objects may retain an entire old pack, including unused bytes. The builder targets 2 GiB per pack, allows one oversized file per pack and may regroup smaller contributions to stay within 256 packs.

- `sharedBytes` counts full packs referenced by multiple local manifests. `addedBytes` counts unshared pack bytes at observation time.
- rawBytes counts pack references, uniqueBytes deduplicates within each scope, physicalBytes counts hydrated bytes and allocatedBytes estimates disk blocks allocated for pack data. These metrics exclude build inputs, metadata, trees and daemon caches.
- queue counts incomplete packs. During final verification cachedBytes can stay 4096 below bytes. Wait for equality and confirm the pack IDs in stats.packs. hotBytes counts successful read-ahead advice. hotCachedBytes credits it only when fully cached. Neither measures RAM residency.
- mountMs measures mount preparation. coldMs and warmMs are worker launch samples classified by in-process history. Compare client time to verified first output separately.

</details>

### Account for transfers

Subtract two snapshots from the same worker instance. Restarts reset counters. To test a peer transfer, fully cache a pack on A and wait for its report. On B, which lacks the pack, preheat the same image in the same scope and run the example. Compare the increase in B’s `peerBytes` with A’s `uploadBytes`. For a zero delta, check local reuse, peer eligibility and origin fallback.

<details>
<summary>Distinguish direct, proxy, origin and background traffic</summary>

These counters measure application payloads. Use network telemetry for wire traffic.

| Counter | What it counts |
| --- | --- |
| originBytes | Pack Range payloads received directly from the origin, including complete packs fetched in `local` mode. |
| verityBytes | Hash trees at least 4 MiB fetched in 2 MiB ranges with up to six in flight while the worker transport is running. Counts received ranges before the final digest check. Excludes smaller trees, metadata, manifests, local reuse and standalone CLI verification. |
| peerBytes / dragonflyBytes | Direct peer payloads / proxy payloads. A proxy may use its cache, another daemon or the origin. Do not add these to originBytes to estimate origin billing. |
| downloadBytes / uploadBytes | Received pack ranges, including `local` downloads / direct uploads. uploadBps and downloadBps report bytes per second. Use peerStats, windowHits, windowMisses and invalidBlocks to investigate retries. |
| hydrationBytes | Background copy writes. Repeated writes can count again. Use cachedBytes for progress. |

</details>

### Test origin outages safely

1. On an isolated worker verify that the signed manifest, metadata, hash trees and all required packs are local. Include boot images if restarting the host.
2. Keep the control plane available, isolate the image origin and peers and repeat the Python test in a new sandbox. This checks the selected image only. Other templates, imports, checkpoints and external services may still need a connection.
3. Before completion, applications can use local data but missing blocks may return I/O errors. Once a source is available, retry the failed read in the application and verify the result. The platform never substitutes zeroes or replays a command automatically.

After a restart, `lazy` workers re-register sources from signed local manifests and resume partial copies from saved bitmaps. A `local` worker checks for incomplete packs at mount time. A `status` entry confirms only that a local manifest exists. A missing signed image, signature or scope error, digest mismatch or failed mount stops preparation. Restore the trusted key and matching artifacts before retrying. There is no runtime OCI fallback.
