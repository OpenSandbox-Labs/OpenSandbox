# Distribute signed images on demand

[Documentation](README.md) · [简体中文](distribution.zh-CN.md) · [How a sandbox reads a shared image](implementation/distribution.md) · [Reproduce the multi-host tests](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/main/tests/distribution/README.md) · [Raw data](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/main/docs/benchmarks/distribution-v2.0.0.json)

Suppose a coding agent needs Python immediately but imports a large numerical library only for some jobs. A cold worker can read the interpreter first and fetch the library later. The first access may stall if the network is slow. Preheat before a burst or when predictable latency matters. This v2 option is off by default. Existing E2B clients keep using the template ID.

## Upgrading from v1.9

Upgrade the controller and workers together after draining the pool and backing up the database, signing material and object storage. Leave distribution disabled for the first start. Verify an existing template, then enable one publisher and a test pool. Publish an existing OCI digest with the steps below before preheating it. Older images can still follow the OCI path. Keep the original OCI blobs and test a restart and a rollback with the same template before switching the rest of the pool.

E2B code keeps its existing template ID. For the native Go SDK, update both the dependency and imports to `github.com/OpenSandbox-Labs/OpenSandbox/sdk/go/v2`. See [SDK installation](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/main/sdk/README.md).

## Try one template

1. Ask the operator to enable a publisher and one worker as described below. [Import a Docker image](docker-images.md) on the publisher. With a configured CLI, run the command below. Wait for ready and save both templateID and imageDigest. The registry digest can differ after guest injection.
2. Use the templateID in [your E2B client](guides/e2b.md). Run `python --version` and then `python -c "import ssl; print(ssl.OPENSSL_VERSION)"`. Save the sandbox ID, first successful output time and pool. Delete the sandbox, create another on the same worker and compare. Keep the build and warm pool settings fixed.
3. In **Image cache**, match the digest and pool. Ask ops to check the worker’s cached bytes before and after. A ready node alone proves neither a cache hit nor a complete download. Preheating an image does not reserve a running sandbox.

```bash
opensandboxctl import-image my-python python:3.12-slim --options '{"memoryMB":512}' --wait
```

## Choose the deployment

Follow the [quickstart](quickstart.md) on a dedicated Ubuntu 24.04 x86-64 host. Verify the local worker and /readyz first. For one host use the publisher steps only. For several workers add an origin, then optionally add the peer network **before** packaging. Use the same v2 build throughout. Drain existing workloads before changing kernel modules or restarting a worker.

### Host and disk checks

Use a root shell on the host. The installer needs apt access and downloads ComposeFS sources if mkcomposefs is missing. It configures NBD (256 devices, max_part=0), loop, dm-clone, dm-verity, EROFS and OverlayFS. The kernel must support OverlayFS data-only lower layers with metacopy and redirect_dir. The script checks module and tool availability, including nbdkit’s curl plugin. Only an actual image mount exercises the layer options.

Use a local filesystem with fallocate, hard links and direct I/O. Keep the absolute cache directory owned by the worker user, mode 0700. On each cold worker budget **the full size of each distinct missing pack plus 16 MiB per clone bitmap** before the first read. Add room for hash trees, metadata, logs, daemon caches and writable sandbox disks. A publisher also needs the OCI layout, temporary unpack and generated packs. For example, two missing 1 GiB packs reserve 2 GiB plus 32 MiB before overhead. On-demand reads can reduce initial transfer. The reservation stays the same.

Allow space for the Dragonfly cache too. Fragments and a hydrating pack can coexist, temporarily consuming nearly twice the pack size. A worker daemon checks every 15 seconds and evicts tasks after 90 seconds of inactivity. Continued access can extend retention. Separate seeds check every minute and retain tasks for six hours. Each daemon has a 20 GB threshold. Reserve free disk space separately. The console cleans unreferenced worker packs and leaves temporary fragments to daemon GC. Check both stores in one invocation to avoid counting hard links twice.

```bash
volume=$(docker volume inspect opensandbox-dfdaemon --format '{{.Mountpoint}}')
du -sh /var/lib/opensandbox/distribution/scoped "$volume"
```

### One host

For the quickstart release, work in /opt/opensandbox/current. For source builds use the repository root. The publisher creates an Ed25519 key pair under /etc/opensandbox. Keep distribution.key mode 0600 on this host only and back it up securely. Its presence at the default path enables signing when distribution is enabled. Never run publisher on a verifier.

```bash
uname -r
df -h /var/lib
bash deploy/distribution.sh publisher
bash deploy/distribution.sh check
df -h /var/lib/opensandbox/distribution
```

Add or update these lines in /etc/opensandbox/opensandbox.env without replacing existing settings. The release worker reads this file on startup. For a source build supply the same values to the host worker process.

```ini
OPENSANDBOX_DISTRIBUTION_DIR=/var/lib/opensandbox/distribution
OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=/etc/opensandbox/distribution.pub
OPENSANDBOX_DISTRIBUTION_SIGNING_KEY=/etc/opensandbox/distribution.key
```

Restart the release worker, then wait for a fresh report in **Image distribution**. An active unit alone does not prove that a signed image mounted. Try the Python template above and inspect its digest. The built-in Compose setup uses local MinIO. It does not need a peer network.

```bash
systemctl restart opensandbox-compose-worker.service
systemctl is-active opensandbox-compose-worker.service
curl -fsS http://127.0.0.1:18789/readyz
```

### Multiple workers with an S3 origin

With the quickstart release, keep the default MinIO endpoint. The SSH workflow forwards it to port 39000 on each remote worker. For an independently configured origin set OPENSANDBOX_ARTIFACT_ENDPOINT to an HTTPS service URL without a bucket path and OPENSANDBOX_ARTIFACT_BUCKET to the same system bucket on both sides. Supply service secrets artifact-access and artifact-secret via OPENSANDBOX_CONFIG_DIR or the state directory. Verify publisher writes and Range GET responses (206, correct Content-Range and length). Never give tenants access to this bucket.

For a manually provisioned verifier, run `bash deploy/distribution.sh install`, deliver only distribution.pub through a trusted channel, compare its fingerprint and set the directory and public key variables. Leave the signing variable unset. For packaged workers the installer performs these steps with the supplied public key. Skip to installation if you do not need peers.

### Optional peer network

Use a separate manager and at least two workers. Keep one trusted Dragonfly cluster per pool and zone. Install Docker with Compose v2, wireguard-tools and nftables. The installer does not provision WireGuard. This example uses an unused private /24.

| Host | wg-osb | AllowedIPs (one peer per entry) |
| --- | --- | --- |
| Manager | 10.42.0.1/24 | 10.42.0.2/32, 10.42.0.3/32 |
| Worker A | 10.42.0.2/24 | 10.42.0.1/32, 10.42.0.3/32 |
| Worker B | 10.42.0.3/24 | 10.42.0.1/32, 10.42.0.2/32 |

Provision /etc/wireguard/wg-osb.conf (0600) on each host. Use a unique local key, the interface address above and a separate peer section for each other host with its verified public key, reachable UDP endpoint and individual /32. Allow the selected tunnel UDP port only between participating hosts. Avoid overlap with Docker, management and sandbox routes. The installer drops traffic to this /24 that would leave outside the tunnel. Set /etc/opensandbox/p2p.env on every host to the single line `MANAGER_IP=10.42.0.1`, adapting all addresses together. On each host start the tunnel and check the route to another member, then confirm recent handshakes after sending traffic. Set OTHER_TUNNEL_IP to another host’s tunnel address.

```bash
systemctl enable --now wg-quick@wg-osb
ip -4 -o addr show dev wg-osb
ip route get "${OTHER_TUNNEL_IP:?}"
wg show wg-osb latest-handshakes
```

1. On the manager run `sudo bash deploy/distribution.sh cluster` for the manager, scheduler and two seeds. For manual workers run `sudo bash deploy/distribution.sh peer` for dfdaemon. The packaged installer does this automatically. Allow TCP 65003, 8002, 4010/4015 and 4020/4025 on the manager and 4000/4005 and 65112 on workers only inside the tunnel. Keep 65001 and 65111 local.
2. Set `OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001` on each participating worker. Use `OPENSANDBOX_DISTRIBUTION_ZONE` to distinguish zones within a region. Without it, the region is the zone. Restart and inspect **Image distribution**. A WireGuard tunnel alone does not register a peer.

### Install a packaged worker

Set the directory, public key and optional proxy, zone and link speed **before** running the worker packaging workflow. The package includes the public key and service credentials. Protect its transfer and never print the stream. It writes `.state/artifacts.env` with the standard cache path and public key path. The installer runs the dependency setup and starts dfdaemon when configured. Prepare the tunnel and manager first.

For the quickstart release run this on the control host for each trusted SSH destination. Replace the address and verify the host identity first. The release command loads /etc/opensandbox/opensandbox.env. Use `sudo opensandbox-release worker-add 192.0.2.10 ubuntu` for origin-only access. For a worker with the tunnel prepared, pass peer settings to the packaging command instead. Avoid conflicting entries in the environment file.

```bash
sudo env OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001 \
  OPENSANDBOX_DISTRIBUTION_ZONE=zone-a OPENSANDBOX_LINK_MBPS=1000 \
  opensandbox-release worker-add 192.0.2.10 ubuntu
```

On Ubuntu 24.04 x86_64 with systemd and cgroup v2 CPU, memory and PID controllers, the SSH workflow runs the following command as root after unpacking. For manual installation, supply your own node ID, pool ID, local worker port, local forwarded PostgreSQL and Redis ports, namespace and region in that order. The control host must maintain the tunnels separately.

```bash
cd /opt/opensandbox-worker
bash deploy/worker-install.sh "$NODE" "$POOL" "$PORT" "$PGPORT" "$REDISPORT" "$NAMESPACE" "$REGION"
systemctl is-active opensandbox-worker
journalctl -u opensandbox-worker -n 30 --no-pager
```

## Publish and inspect

For the default release, the standalone binary needs the worker state path and MinIO endpoint in addition to the distribution settings. In a root shell on the publisher, with the default port, run the following. Adjust for your installation. Keep shell tracing off.

```bash
cd /opt/opensandbox/current
set +x
set -a
source /etc/opensandbox/opensandbox.env
set +a
export OPENSANDBOX_STATE=/var/lib/opensandbox/compose-worker
export OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:${OPENSANDBOX_ARTIFACT_PORT:-19000}
export OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
```

Use a root shell in the publisher’s working directory with the same environment as the service. Set TEAM_ID to the exact workspace ID and IMAGE to the resulting imageDigest (64 lowercase hex characters without sha256:). Use the compiled Rust binary. Adjust BIN to your build. For an existing verified OCI layout under .cache/oci, publish explicitly if it was imported before enablement. This requires umoci.

```bash
BIN=./target/debug/opensandbox
SCOPE=$(printf %s "${TEAM_ID:?}" | sha256sum | cut -d' ' -f1)
"$BIN" distribution publish "$SCOPE" "${IMAGE:?}"
"$BIN" distribution verify "$SCOPE" "$IMAGE"
"$BIN" distribution status
```

Repeat verify and status on the target worker with its own configuration. Verify checks the signed manifest, metadata and hash trees. It does not download every pack. Reserve the literal scope public for operator-approved shared images. Never republish a private image there. Workspace hashes partition caches but cannot protect data from an untrusted host operator.

For a packaged verifier, set SCOPE and IMAGE to the same values on that host. Run these checks in a root shell while its SSH tunnels are up. A valid v2 manifest binds scope, image, metadata, pack sizes, digests and roots to the trusted public key. Keep the key outside the bucket.

```bash
cd /opt/opensandbox-worker
set +x
set -a
source .state/artifacts.env
set +a
export OPENSANDBOX_STATE="$PWD/.state"
./target/debug/opensandbox distribution verify "${SCOPE:?}" "${IMAGE:?}"
./target/debug/opensandbox distribution status
```

## Operate the pool

Open **Image distribution** at `/admin/distribution`. Admin and ops can inspect it. Only admin can write. Select a target node, preheat by scope and image, then match the command ID in recent commands. Queued means accepted. A successful preheat prepares the mount. Watch cachedBytes approach bytes before testing independence from the origin.

For scripts, set BASE to the HTTPS control URL and SESSION to a short-lived administrator session. Use jq and the node and pool IDs from the first response. Keep shell tracing off. The last request sets the background percentage to 20 while retaining the other pool fields. Save and review the original policy first.

```bash
api() {
  printf 'x-opensandbox-session: %s\n' "${SESSION:?}" | curl -fsS -H @- -H 'Content-Type: application/json' "$@"
}
url="${BASE:?}/admin/api/distribution"
api "$url" | jq '{pools,nodes,commands}'
body=$(jq -nc --arg image "${IMAGE:?}" --arg scope "${SCOPE:?}" '{action:"preheat",$image,$scope}')
api "$url/nodes/${NODE:?}" -d "$body"
api "$url" | jq '.commands'
policy=$(api "$url" | jq -ce --arg id "${POOL:?}" '.pools[] | select(.id==$id) | .policy') &&
  api -X PUT "$url/pools/$POOL" -d "$(jq '.backgroundPercent=20' <<<"$policy")"
```

- POST action `stop` or `resume` alone persists the background pause or resumes it. Foreground reads can still fetch missing blocks. Use `clean` with both image and scope for targeted eviction. Omitting both requests node-wide cleanup. Drain active sessions first. Shared packs remain while referenced.
- PUT saves a complete policy. It replaces automatic selection even if you only intended to change one field. To prevent sharing, explicitly save both p2p and uploads as false before adding workers.

### When workers share data

With no saved policy, one worker runs without P2P. A pool automatically enables P2P and uploads when at least two ready workers in one zone report distinct tunnel addresses and fresh heartbeats for their current instances within 15 seconds. If that condition disappears, the automatic policy turns both off. This is a pool-wide setting. Each direct source must also have a fresh heartbeat and report, permit uploads and belong to the same pool. Cross-zone access defaults off and needs both ends to agree. Direct peers must share the private /24. Put distinct same-pool node IDs in seeds to prioritize them.

For each missing range, the worker tries verified local content, then authorized peers in rotation. Different windows can use different sources. maxSources defaults to 4 and accepts 1–16, with at most 16 direct attempts per window. Attempts are sequential. Only public packs can then use Dragonfly. Private packs bypass its cache. The final Range request goes to the origin if originFallback is true (default). Disabling it can cause read failures and does not block manifest or metadata retrieval.

Direct sources must report a complete verified pack in the same scope. Requests bind both worker instances, the signed manifest, path, range and timestamp. Keep clocks synchronized within 15 seconds. A stale policy (over 45 seconds) disables worker peer transfers. Origin access still depends on the last fallback setting, PostgreSQL and the object store.

### Which reads take precedence?

These levels describe local scheduling decisions. A worker counts active operations across the process. It cannot assign every NBD request to a particular sandbox or guarantee strict preemption.

| Priority | Work | Behavior |
| --- | --- | --- |
| P0 | Running sandbox awaits data | During call, connect, browser, pause or snapshot, background copying runs at one quarter budget. New hot-file advice and proactive replica work wait. |
| P1 | New sandbox starts | During start, background copying runs at half budget unless P0 is active. Both foreground paths bypass the copy queue and favor 256 KiB windows when direct sources exist. |
| P2 | Previous startup files | Best-effort in-process profiles per scope and image. The worker advises the kernel to read up to 64 files, 1 MiB each and 8 MiB total. Set OPENSANDBOX_IMAGE_PREFETCH=0 to disable. |
| P3 | Complete the local copy | One paced queue rotates between packs and can read four 256 KiB chunks concurrently per step. Verification and local cutover precede sharing. |
| P4 | Other templates expected soon | Cache rules select replicas. New replication jobs yield to active starts, commands and pressure. Existing transfers may continue. There is no prediction of an agent’s next template. |

Placement can favor cached or shared packs, hot files and same-zone suppliers and penalize a long queue. Eligibility, pool constraints and resource admission still apply. Manual preheat prepares a mount separately.

### Budget and pressure

- Set OPENSANDBOX_LINK_MBPS to an integer from 1 to 1000000. The default pacing basis is 1000 Mbps. Direct uploads share 20% (25 MB/s) with maxUploads 8. Background copying shares 30% (37.5 MB/s) across packs. Actual throughput depends on workload and link conditions. Foreground reads bypass the background queue. Without an override, network pressure sampling uses reported interface speeds where available.
- The shared PostgreSQL origin budget defaults to 32 concurrent Range requests and 512 MiB/s (OPENSANDBOX_ORIGIN_CONCURRENCY and OPENSANDBOX_ORIGIN_MIBPS). Configure consistently. Dragonfly has independent per-daemon settings of 64 MB/s upload, 128 MB/s download and 32 MB/s back to source. The Worker renews a 45-second nftables lease on wg-osb. Disabling uploads or stopping distribution blocks other nodes from reading the local daemon cache as soon as the policy takes effect. If the Worker disappears the lease expires, while the cached bytes stay on disk. The tunnel polices the combined rate of the peer ports, including transport overhead. The separate manager and seeds keep serving their own public caches.
- The public proxy rule sets schedulingPolicy to always. With the default auto policy a 4 MiB range can bypass the scheduler. After upgrading, run deploy/distribution.sh peer on each drained Worker to refresh the rule and the firewall. Do not publish ports from a shared host network.
- Check effective.reasons when commands stay queued. Manual pause, draining, memory pressure, migration, CPU at 80%, network at 75%, disk capacity or I/O busy at 80% can suspend background copying, preheating and peer transfers. Foreground reads may still need origin access. Disk capacity pressure can trigger cleanup. I/O pressure alone does not. Resume clears the manual flag only.

## Follow a read and diagnose failures

The publisher maps file paths to content hashes in ComposeFS metadata, reuses packs within a scope and stores new data in read-only EROFS packs. Objects under `distribution/v2/<scope>/` precede the signed manifest. OverlayFS connects the metadata to pack contents. dm-verity checks blocks against the signed roots. dm-clone copies missing regions from a read-only NBD source to local storage. The worker serves Range reads via loopback and can finish copying in the background. Sandbox writes remain private.

### Check an incremental build

Change one file and publish a second version on the same publisher in the same scope. Keep both versions on one worker and compare images[].packIds. Reuse requires a valid local pack, index and hash tree. Changing a file creates a new content object. Unchanged objects can retain a whole older pack, even if some bytes in it are no longer used. The builder groups new objects around 2 GiB, allows one oversized file per pack and may regroup smaller contributions to stay within 256 packs.

- sharedBytes counts full packs referenced by multiple local manifests. addedBytes counts unshared pack bytes at observation time. To measure the increment from version A to B, sum only B’s pack IDs absent from A, using pack sizes from the manifests.
- rawBytes counts pack references, uniqueBytes deduplicates within each scope, physicalBytes counts hydrated bytes and allocatedBytes estimates disk blocks allocated for pack data. Allow extra space for metadata, trees and daemon caches.
- queue counts incomplete packs. During final verification cachedBytes can stay 4096 below bytes. Wait for equality and confirm the pack IDs in stats.packs. hotBytes counts successful read-ahead advice. hotCachedBytes credits it only when fully cached. Neither measures RAM residency.
- mountMs measures mount preparation. coldMs and warmMs are worker launch samples classified by in-process history. Compare client time to verified first output separately.

### Account for transfers

Take two snapshots of the same worker instance and subtract counters. Worker restarts reset counters. These counters measure application payloads. Use network telemetry for wire traffic.

| Counter | What it counts |
| --- | --- |
| originBytes | Pack Range payloads received directly from the origin. |
| verityBytes | Hash trees at least 4 MiB fetched in 2 MiB ranges with up to six in flight while the worker transport is running. Counts received ranges before the final digest check. Excludes smaller trees, metadata, manifests, local reuse and standalone CLI verification. |
| peerBytes / dragonflyBytes | Direct peer payloads / proxy payloads. A proxy may use its cache, another daemon or the origin. Do not add these to originBytes to estimate origin billing. |
| downloadBytes / uploadBytes | Newly filled read windows / direct uploads. uploadBps and downloadBps report bytes per second. Use peerStats, windowHits, windowMisses and invalidBlocks to investigate retries. |
| hydrationBytes | Background copy writes. Repeated writes can count again. Use cachedBytes for progress. |

To check a peer transfer, fully cache one pack on A and wait for its report. On B, select the same scope and image with a missing pack. Record counters, preheat and run the example. Compare peerBytes on B with uploadBytes on A. A zero delta can mean local reuse, an ineligible source or fallback. An origin outage test needs all relevant packs, including the boot images if restarting the host.

### Test origin outages safely

**What happens before the download finishes?** If all sources disappear, the application can still use local data. Reading a missing block may return an I/O error. Once a source is available again, retry the failed read in the application and check the result. OpenSandbox never substitutes zeroes for missing data or automatically replays a command. Treat a version as ready for offline use only when all required packs have passed verification.

On an isolated worker, check that the signed manifest, metadata, trees and every required pack are local. Verify the image and wait for complete cache coverage. Keep the control plane available, isolate the image origin and peers, then repeat the Python test with a new sandbox. This checks the selected image path only. Other templates, imports, checkpoints and external services may still need connectivity.

After restart the worker re-registers sources from signed local manifests and resumes partial copies with saved bitmaps. A status entry only confirms a local manifest. A missing index (HTTP 404) can allow OCI fallback. A bad signature, a scope or image mismatch and origin errors are failures. Restore the trusted key and matching artifacts before retrying.

### Troubleshooting

- **Out of space.** Pause background work and stop new placement. Check free space and inodes on the cache filesystem. A failed fresh reservation rolls back that pack’s new files. Existing valid partial downloads are retained. Under capacity pressure the worker tries at most one unpinned image per round, skipping manifests modified within 120 seconds and protecting the default and desktop images. A manual clean can remove unused defaults. Target one scope and image first. Active sessions, shared packs or concurrent mounts can prevent reclamation.
- **Stuck clone.** Check `dmsetup status`, `journalctl -k` and the worker log. A disconnected NBD source can reconnect during polling. Lack of a free NBD device requires freeing unused images or adding capacity. Do not force detach, remove bitmaps or unload active modules. If corruption persists, drain the node, restore verified content and retry.

- **Unexpected OCI load.** Check the service environment, signed index and installer check. Disabled distribution, unavailable kernel support or an absent manifest can use [the OCI path](lazy.md). If /dev/nbd255 is missing, schedule a reboot after installation. Never unload active devices.
- **Bad signature or I/O error.** Isolate the node. Compare public key fingerprints, scope and digest. Verify origin objects and inspect kernel logs. Restore trusted objects before cleaning unused copies and preheating again. Never bypass verification or manually delete mounted files.
- **Slow or stalled reads.** Check report age, queue, disk space, WireGuard handshakes, dfdaemon and origin Range access. Compare deltas in peerBytes (direct), originBytes and dragonflyBytes. Proxy bytes include cache traffic and cannot prove a remote peer hit. After restart, verify recovery with status and a real command on a new sandbox. For rollback, drain, unset the distribution directory and proxy, restart and verify OCI access before returning the node to service.
