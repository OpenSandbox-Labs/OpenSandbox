# Test distributed images

[简体中文](README.zh-CN.md) · [Operator guide](../../docs/distribution.md) · [v2.0.0 samples](../../docs/benchmarks/distribution-v2.0.0.json)

Run these disruptive tests only in a disposable cluster. They can drop a node's entire image cache, exhaust its sandbox quota and interrupt downloads. Use a dedicated S3 bucket and database. Keep credentials, network addresses and host scripts out of test reports.

## Before starting

- Use an Ubuntu 24.04 x86-64 publisher, three separate gVisor Workers, one pool and a private network. Follow the operator guide, install the test dependencies with `npm ci --prefix tests`, and run the commands below as root in the service directory. The publisher also needs Node.js 22+, jq, umoci, mkcomposefs and the OCI layout for the signed base under `.cache/oci/`. Allow at least 40 GiB of free space on each host.
- For cold starts, peer transfers and recovery, configure **all three Workers** with `OPENSANDBOX_DISTRIBUTION_MODE=lazy` before installing and starting them. On each worker load the service environment and run `bash deploy/distribution.sh check` to verify NBD and dm-clone. Keep the signing key on the publisher. Enrolled workers receive only the verification public key.
- Run the scripts with the test service’s absolute `OPENSANDBOX_STATE` and `OPENSANDBOX_DISTRIBUTION_DIR` on each host. Export the cache path explicitly even when the service uses its default. Configure the same test bucket on the publisher and workers.
- Use a fresh `opensandbox_test_` namespace with a 12-character lowercase hex suffix, the API and state directory expected by [runtime.mjs](../runtime.mjs), and test accounts demo, other, admin and viewer. Require different workspaces for demo and other. Verify identity before loading any test credentials. Use dedicated worker IDs A, B and C in the shell variables below.
- Build the Linux binary and run `cargo test --locked --bin opensandbox distribution::` and `cargo test --locked --test distribution-control`. Then run `cargo test --locked --bin opensandbox distribution::build::tests -- --ignored --nocapture` on a privileged test host. The last command uses Linux mounts and builds 100 related templates.
- No daemon cache is required for the first two tests below. Confirm all three Workers have mounted the signed public base, the P2P policy and uploads are on, and the admin view lists no other sandboxes.

```bash
export OPENSANDBOX_DISTRIBUTION_TEST=disposable
export OPENSANDBOX_REPORT_DIR="$PWD/.cache/v20-results"
mkdir -p "$OPENSANDBOX_REPORT_DIR"
BIN=./target/debug/opensandbox
node tests/distribution/acceptance.mjs
node tests/distribution/private.mjs "$BIN"
make_image() {
  local hash
  hash=$(bash tests/distribution/large-image.sh "$1") || return 1
  "$BIN" distribution publish public "$hash" >&2 || return 1
  printf '%s\n' "$hash"
}
small=$(make_image 8)
bash tests/distribution/integrity.sh "$BIN" "$small"
image=$(make_image 10240)
template=$(node tests/distribution/benchmark.mjs prepare "$A" "$image")
```

Confirm that A and B have both completed the two packs. Preheat the digest from the admin console if needed. For the **proxy** test, use three newly generated digests whose additional packs have never been downloaded. The script removes the first complete replica after filling A. Its dfdaemon cache and the seed caches are retained. The test requires lower measured origin traffic on B. Verify the two seeds and scheduler are healthy again before proceeding.

```bash
node tests/distribution/proxy.mjs "$A" "$B" "$(make_image 46)" "$(make_image 48)" "$(make_image 50)" "$PROXY_HOOK"
node tests/distribution/guard.mjs "$A" "$A_TUNNEL_IP" "$WORKER_HOOK"
```

Enable all three workers for placement. This test removes the large image from A and C, checks placement on B, and attempts to remove an in-use image. Preheat A again and **wait for both A and B to finish** before measuring cold starts.

```bash
node tests/distribution/placement.mjs "$A" "$B" "$C" "$image" "$template"
```

While A is copying the large pack, run `node tests/distribution/throttle.mjs "$A" 5000` on the management host. Replace 5000 with A’s configured link speed in Mbit/s. Use an otherwise idle pool with the default 30% background budget and at least 40 seconds of copying left. The test briefly lowers the entire pool to 1% and waits for A to report the original setting again.

Use a fresh 64 MiB addition for the temporary storage check. On the publisher run `probe=$(make_image 64)` and obtain PACK with `jq -r '.manifest.packs[] | select(.bytes == 67112960) | .id' "$OPENSANDBOX_DISTRIBUTION_DIR/scoped/public/manifests/$probe.json"`. Start `bash tests/distribution/peer-cache.sh "$PACK"` on B, then immediately preheat the probe digest only on B from the console. The script compares hashes, waits for proxy eviction and verifies the retained pack. This requires proxy traffic. Leave the daemon running and avoid further requests for that pack.

## Measure a cold Worker

Disable **new sandbox placement** on A and B by setting their active limit to zero, leaving both ready to serve data. Only C accepts sessions. Allow 105 active sessions, 30 requested CPU cores, 14,000 MiB memory, 6,200 MiB of workspace capacity and 128 concurrent requests in this test workspace. C must retain a separate, usable bootstrap image for its own health checks. The empty-cache trial clears the entire distribution cache on C before each round. Use a disposable node.

```bash
export OPENSANDBOX_RX_COUNTER="$RX_HOOK"
run() { node tests/distribution/benchmark.mjs "$1" "$C" "$image" "$template" "${2:-}"; }
run empty 10
# Evict both packs, then keep the base image pinned for a second batch.
run concurrent-empty 100
run concurrent 100
# Run immediately, while the added pack is still downloading.
node tests/distribution/latency.mjs "$C" "$template"
# Wait for cachedBytes == bytes, including final verification.
run offline
node tests/distribution/sharing.mjs "$C" "$template" "$SAMPLER"
node tests/distribution/offline.mjs "$C" "$template" "$ORIGIN_HOOK"
node tests/distribution/origin.mjs "$C" "$image"
# Preserve the 100-request report. This interrupts peer and origin reads across the pool.
OPENSANDBOX_REPORT_DIR="$PWD/.cache/partial" run concurrent 1
node tests/distribution/partial.mjs "$C" "$template"
```

For a separate fault run, use `run concurrent 100` again. On C, with the same test environment and namespace, execute `bash tests/distribution/recovery.sh "$PACK" "$TEST_UNIT"` while at least 1 GiB is missing. PACK is the digest of the large EROFS pack, not the image digest. The script checks the NBD PID and restart cursor. On the management host, run `run read` to verify four independent file offsets. Restore the pool limits and decommission the cluster.

### Environment-specific hooks

Supply absolute paths to local executables. Restrict each hook to the test machines and run it with operator credentials. No hook runs inside a sandbox.

| Hook | Contract |
| --- | --- |
| RX_HOOK | Given C's ID, print its physical NIC's `rx_bytes` counter. Do not add tunnel counters. |
| SAMPLER | Given two sandbox IDs, run `node tests/distribution/sample.mjs "$1" "$2"` on C with CAP_SYS_ADMIN. Return only the JSON summary. |
| ORIGIN_HOOK | Accept down, check, up. Stop only the isolated image store, confirm it is down and restore it. |
| PROXY_HOOK | Accept seed-down, scheduler-down, up. Stop one seed, then the scheduler, then restart both. |
| WORKER_HOOK | Accept stop, daemon-alive, start. Stop A's Worker, verify its dfdaemon is still serving locally, then restart the Worker. |

## Interpreting the samples

Cold trials run a native first command that checks the size of a synthetic, non-sparse 10 GiB file and prints a known string. The client timer includes API, placement, mount, startup, execution and output checks. No model is loaded. The two supplying nodes were warm. This is a **cold destination**, with a persistent bootstrap image, a local network and a live control plane. The receive counter also covers metadata, heartbeats and incidental traffic.

Both batches check 100 unique sandbox IDs and successful command results. The empty cache needs two jobs, one per missing pack. The second batch first preheats the base image from `.cache/image`, then verifies that only the new pack needs a job. The latency test alternates eight groups of 100 foreground commands in ABBA BAAB order. Each checks an 8 MiB checksum. Origin traffic uses payload counters for packs and large verity trees, excluding small metadata, retries below the application layer and wire overhead. The comparison uses two full downloads of the additional pack. A separate proxy test measures daemon reuse. Shared file pages do not imply anonymous heap sharing.

The published sample file keeps the first measurements at the top level. `workerGcRetest` repeats startup, both concurrency runs, page sharing, foreground latency and proxy failures with the shorter worker cache lifetime. The repeated first command took 870 ms at P50 and 989 ms at P95. The temporary 64 MiB pack copy disappeared in 92 seconds. The verified local pack remained readable.

Percentiles use nearest rank. Keep the full samples, machine profile and failed trials when tuning. `node tests/distribution/report.mjs --check` checks published values against the samples. `--render` updates the README and site, and `--release en` or `--release zh` prints the corresponding notes. These results describe a small test cluster, not an SLA.
