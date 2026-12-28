# Sandbox startup benchmark

[简体中文](benchmarks.zh-CN.md)

## v1.8 runtime measurements

We ran 100 serial trials per path on a shared Linux host with 8 logical CPUs (Intel(R) Xeon(R) 6982P-C) and 30.4 GiB RAM. Each release used its own locally cached image, a 0.5 vCPU template and gVisor systrap. The client used Node.js v22.22.0 and E2B Code Interpreter 2.8.3. Host load can vary. The P50 targets apply to this test profile.

| Operation (ms) | v1.7 P50 | v1.8 P50 | P95 | P99 | Target | Result |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Warm create, API return | 43.94 | 9.91 | 14.31 | 16.31 | &lt; 20 | Met |
| Warm + native first command | 94.93 | 26.75 | 66.86 | 72.49 | &lt; 50 | Met |
| Warm + E2B first command | 141.90 | 41.43 | 65.17 | 89.38 | &lt; 50 | Met |
| Cold start, cached image | 388.98 | 140.03 | 172.40 | 179.80 | &lt; 200 | Met |
| Live Fork, one child | 707.96 | 233.21 | 297.61 | 333.86 | &lt; 300 | Met |
| Full pause | 126.43 | 64.94 | 76.06 | 80.29 | &lt; 80 | Met |
| Full restore | 363.94 | 174.26 | 235.76 | 255.82 | &lt; 200 | Met |
| Light sleep | 21.23 | 6.59 | 9.80 | 15.39 | &lt; 10 | Met |
| Wake from light sleep | 97.12 | 24.62 | 65.61 | 79.32 | &lt; 50 | Met |

Creation alone stops at API return. Both pause modes include a state read. All other rows include a verified first command. We time native and E2B first commands separately. Image transfer, pool preparation and 175.8 seconds of quota waits between rounds are outside individual requests. All 700 lifecycle checks and 100 native commands passed their functional assertions. During development, five groups hit rate limits in round 18. The [data file](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/runtime-v1.8.0.json) preserves that run and its retest under `diagnostics.quota`.

### Fork and pause

Server-side medians for one live Fork were 55 ms to capture, 126 ms to restore and 3 ms to finalize. Percentiles are not additive. In a separate six-round test, a parent held 32 MiB of Python data. Median time until all three children returned verified command results changed from 921.98 ms on v1.7 to 544.71 ms on v1.8. We checked memory and file writes independently in every branch and the parent. See [how Fork works](implementation/runtime.md#fork-from-a-running-session).

To investigate the full-pause regression, we paused immediately after the first command 16 times per release. Medians were 74.49 ms on v1.6 and 106.23 ms on v1.7. Letting the v1.7 instance idle for 140 ms before starting the timer reduced the median to 75.36 ms. Separate tracing found cgroup CPU throttling in all eight full pauses on v1.7. Available CPU time contributed to checkpoint latency. The idle delay was confined to this diagnostic control.

### Interleaved comparison

The 100-round runs took place at different times. To compare under similar host conditions, we also ran v1.7, v1.8, v1.8 and v1.7 in that order twice, with six rounds per batch. The table shows P50 over 24 rounds per version. See `comparison` in the [v1.8 data](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/runtime-v1.8.0.json) and the [v1.7 historical baseline](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.7.0/runtime-v1.7.0.json).

| Operation (ms) | v1.7 | v1.8 |
| --- | ---: | ---: |
| Warm create, API return | 27.24 | 11.17 |
| Warm + E2B first command | 88.01 | 43.23 |
| Cold start, cached image | 310.70 | 155.07 |
| Live Fork, one child | 586.31 | 232.90 |
| Full pause | 112.98 | 63.93 |
| Full restore | 282.18 | 161.59 |
| Light sleep | 16.20 | 6.93 |
| Wake from light sleep | 94.70 | 20.62 |

### Concurrent commands

We used 4 or 26 running sandboxes across two workspaces and sent batches of 10, 50 and 100 commands. The table shows the last batch. Each sandbox accepts up to four commands at once. HTTP 429 counts as a rejection. Latency covers only commands that returned the expected output.

| Sandboxes | Requests | Success | HTTP 429 | Other errors | Success P95 (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 4 | 100 | 17 | 83 | 0 | 138.11 |
| 26 | 100 | 100 | 0 | 0 | 333.29 |

## Reproduce the measurements

For a v1.8 source build, use a dedicated Ubuntu 24.04 amd64 test checkout. Prepare the dependencies and start PostgreSQL and Redis. The test harness launches `target/debug/opensandbox`, so the last command replaces that executable with the release build. Building the gVisor control program requires Go 1.26.3 or later. The prebuilt Worker already includes it.

```bash
export PYO3_PYTHON=/usr/bin/python3.12 CARGO_PROFILE_RELEASE_LTO=false CARGO_INCREMENTAL=0
bash deploy/build-control.sh
bash deploy/build-guest.sh --release
export OPENSANDBOX_GUEST="$PWD/guest/target/release/opensandbox-guest"
OPENSANDBOX_TOOLCHAINS=1 OPENSANDBOX_BROWSER=1 bash deploy/rootfs.sh
cargo build --locked --release --bin opensandbox
install -Dm755 target/release/opensandbox target/debug/opensandbox
```

On an isolated Linux test installation with dependencies prepared, run these suites from the repository root. Reports default to `.cache/`.

```bash
SAMPLES=100 bash tests/accept.sh startup-v16
SAMPLES=100 bash tests/accept.sh inline-startup
SAMPLES=6 bash tests/accept.sh fork-batch
OPENSANDBOX_REPORT_DIR="$PWD/.cache/burst-4" bash tests/accept.sh startup-burst
OPENSANDBOX_REPORT_DIR="$PWD/.cache/burst-26" BURST_PROVISION=1 bash tests/accept.sh startup-burst
DENSITY_WORKLOADS=base,python,node,browser DENSITY_STEPS=1,2,4,8,16,32 DENSITY_HOLD_SECONDS=10 bash tests/accept.sh density
LAZY_SDK_TEST=s3 LAZY_ROUNDS=10 bash tests/registry-minio.sh
```

- `startup-v16.json` keeps the existing suite name. Each round runs cached cold start, warm claim, one live fork, full pause and restore, then light sleep and wake. Creation and restore have two readings from the same start, at API return and after verifying the first command. Pause includes a confirming GET. Percentiles use nearest rank on successes. Report failures, cleanup errors and skips separately.
- The default rolling window allows 60 new vCPUs per minute. Between rounds the harness checks headroom for up to eight 0.5 vCPU admissions. It records the wait in `admission.quotaWaitMs`. Timed requests run without interruption or retries.
- `inline-startup.json` measures native `firstCommand` in one POST that claims a warm session and returns its output. The E2B path uses separate `create` and `commands.run` calls and has its own results.
- `fork-batch.json` starts with a parent holding 32 MiB of Python data. Each round creates three children in parallel and times the last verified command result. It then writes and verifies distinct memory and files in the resulting four sessions.
- `startup-burst.json` sends 10, 50 and 100 simultaneous commands across two workspaces and four live sandboxes. It separates successful latency, 429 responses and other errors, then verifies each instance.
- With `BURST_PROVISION=1` the disposable workspaces request quota for 26 sandboxes (0.25 CPU, 192 MiB each). Each instance admits up to four requests at once. This profile requires every request to succeed.
- `density.json` increases live instances in steps. The median drop in host MemAvailable during each hold estimates total physical memory growth. Divide the difference between adjacent levels by added instances to obtain `marginalPhysicalBytes`. Background work and caching introduce noise. Negative values are retained. The highest passing level is a lower bound for that hardware, workload and hold time. The run stops at host or node limits.
- `lazy-sdk.json` uses a fresh mount for each local MinIO round. The `network` field counts image payload bytes through first command completion. Install rclone and mkfs.erofs.

PR and release jobs run 12 serial lifecycle cycles on installed artifacts and retain `startup.json`. When the latest other stable release matches CPU, architecture, cores, runtime, template and sampling conditions, a stage P50 increase exceeding both 35% and 50 ms blocks image, Worker and SDK publication. Mismatched profiles report timings only. Hosted P95 and P99 are informational. The dedicated suites above run separately.

## v1.6 single-host comparison

We ran optimized v1.5.1 and v1.6.0 builds in order on one shared Linux host using the same image. Each path ran 12 serial rounds, so P99 is the sample maximum. Timing starts with the E2B SDK request and ends at verified command output, or at confirmation of paused state. Restore checks file continuity. Other suites ran concurrently, so treat these as observations.

| Path | v1.5.1 P50 / P99 (ms) | v1.6.0 P50 / P99 (ms) |
|---|---:|---:|
| Local image | 446.64 / 609.65 | 422.70 / 505.48 |
| Warm hit | 165.74 / 341.96 | 170.97 / 298.40 |
| Fork | 839.59 / 1008.64 | 777.37 / 906.05 |
| Checkpoint | 119.90 / 145.36 | 99.54 / 134.50 |
| Restore | 474.73 / 595.17 | 430.91 / 531.40 |
| Freeze | 32.93 / 44.08 | 27.59 / 32.02 |
| Thaw | 123.71 / 253.82 | 111.24 / 220.41 |

Median warm create API time fell from 48.10 to 44.66 ms, but median first output rose by 5.23 ms. Warm, local, fork, checkpoint and restore each missed at least one latency target.

Ten separate MinIO rounds used a fresh read-only rclone mount on the same host. At most 103.4 MiB of a 586 MiB EROFS image transferred through verified first output. P50 was 1576 ms and P99 was 1838 ms, missing the 500 ms median target. This excludes image preparation and measures loopback traffic only.

[Raw samples](benchmarks/startup-v16.json) · `SAMPLES=100 bash tests/accept.sh startup-v16` · `LAZY_SDK_TEST=s3 LAZY_ROUNDS=10 bash tests/registry-minio.sh`

Run from the repository root with Node.js 22+, Bash and a disposable workspace on a running [installation](quickstart.md). The key needs create, execute, pause, connect, fork and delete access. Allow at least two simultaneous sandboxes per client. The run consumes quota and may incur charges.

```bash
npm ci --prefix tests
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
E2B_API_KEY="$E2B_API_KEY" OPENSANDBOX_URL=http://127.0.0.1:18789 \
  TEMPLATE=base SAMPLES=10 CONCURRENCY=1 node tests/startup-benchmark.mjs > startup.json
unset E2B_API_KEY
cat startup.json
```

Use a trusted HTTPS endpoint for remote runs. Inspect the Node exit status before unsetting the key. Any failure produces exit code 1. Review each row's failure stage and cleanup errors. Manually check the workspace for leftovers after timeouts or interruptions. Remove sandbox IDs from cleanup errors before publishing.

## Reading the JSON

- Each client repeats the entire cycle before starting another. SAMPLES is the total across clients. There is no discarded warmup. Record the Git revision, server and worker hardware, runtime, pool settings, template digest, cache state, quota and network path alongside each run. Repeat with the same settings. Report cold and prewarmed runs separately using server evidence of pool hits.
- Times are client wall milliseconds. Create ends at SDK return. First command writes and reads a random marker. createToResult includes both through verified command completion. The SDK pauses with default settings. Resume measures connect, fork measures one child from the resumed parent. Separate checks read the marker in each. File continuity alone cannot establish memory restoration.
- Each stage includes successful calls even if a later step fails. Nearest-rank p50 and p99 use the displayed stage count. Missing stages have no successful samples. Ten cycles are a smoke test. Below 100 observations p99 is the maximum. Use hundreds or thousands for tail comparisons and disclose failures.
- cyclesPerSecond counts complete, cleaned-up cycles over total elapsed time including failures and cleanup. It measures mixed workload throughput. For saturation tests increase concurrency in separate runs within quota.
- clientHost reports whole benchmark-host average busy CPU cores and used memory in bytes at start and peak (250 ms sampling, includes caches and unrelated activity). Short spikes can be missed. Capture worker and control-plane metrics separately for resource attribution.

## Compare launch paths

On a dedicated Linux test host with the local worker and test dependencies installed, run `sudo bash tests/accept.sh local-startup`. Read `.cache/local-startup.json` for 12 alternating rounds of cached image, prewarmed process and filesystem snapshot creation. The timer stops at the first stdout callback. The script checks the prepared instance ID and restored file. Preparation is outside the timed section. This is a different workload from the complete command above.

For periodic traffic, configure a template's prewarm settings. A 60-second demand window and a 3,600-second prediction period use the median count from the corresponding upcoming minute in each of the last three hours. The higher of recent demand and forecast is constrained by minIdle and maxIdle. The period must be at least twice the window and at most one day. Manual scaling clears prediction.

## Branching and recovery

`POST /sandboxes/{id}/fork` takes one snapshot and launches up to 20 children concurrently. Quota applies per child. Check each SDK result before using it. A temporary snapshot is reclaimed after creation. Use a named snapshot instead if you need repeatable rollback.

`GET /sandboxes/{id}/lineage` is an OpenSandbox extension. Each entry in `nodes` has an id, kind, parentID, state and creation time. A deleted branch point records ancestry only. It cannot restore data. Keys scoped to one sandbox or template cannot read the tree. Scoped keys need both read and snapshots actions. Older sessions may lack a deleted parent.

On supported hosts runsc can load uncompressed pages in the background after checkpoint verification and decryption. Set `OPENSANDBOX_LAZY_RESTORE=0` on the worker for synchronous loading. Reflinks depend on filesystem support. Work disks on tmpfs still require copies. [Image distribution](lazy.md) covers the separate shared-storage path for on-demand image reads.

## v1.4 single-host results

We ran v1.3.0 followed by v1.4.0 on one shared Linux host with eight logical CPUs, 30.4 GiB of memory and gVisor. Each path ran 12 serial rounds. The [startup data](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/main/docs/benchmarks/local.json) contains 36 samples per version.

| Path | Create P50 (ms) | First output P50 (ms) | Create P95 (ms) |
| --- | ---: | ---: | ---: |
| Warm pool | 45.6 → 42.9 | 132.6 → 100 | 61.7 → 74.7 |
| Cached image | 252.9 → 215.4 | 431.1 → 386.8 | 382.5 → 276.3 |
| Filesystem snapshot | 272.3 → 233.5 | 412.4 → 374.4 | 315.6 → 273.3 |

For non-interactive commands the guest waits up to 4 ms to include the first output with the process ID. Older images still work through log cursors. Host load varies and P95 equals the maximum at this sample size. Warm creation P95 increased in this run.

### Density

Run as root in a disposable Linux checkout with dependencies running, cgroup v2, PSI and a Chromium image. The tests change slot limits and approve quotas inside a temporary namespace.

```bash
DENSITY_WORKLOADS=base,python,node,browser DENSITY_STEPS=1,4,8,16,24,32 DENSITY_HOLD_SECONDS=5 bash tests/accept.sh density
STATE_COST_FORKS=10 bash tests/accept.sh state-cost
```

| Workload | Highest passing tier | P50 memory per instance (MiB) | Ready per second |
| --- | ---: | ---: | ---: |
| Shell | 24 | 32.7 | 2.56 |
| Python | 24 | 35.6 | 2.49 |
| Node.js | 24 | 39.9 | 1.80 |
| Chromium | 8 | 61.7 | 3.27 |

The [density run](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/main/docs/benchmarks/density.json) launched up to four at a time, wrote a 1 MiB file per instance and held each tier for five seconds after heartbeats began. Samples of cgroup `memory.current` taken every second include cache and tmpfs. They cannot establish idle overhead or total host memory growth. Throughput includes workload startup and heartbeat delay, which varies by workload. The browser test checks Chromium liveness and a shell heartbeat without loading a page. Cleanup verifies quota and instance removal after every tier.

A follow-up run with `DENSITY_WORKLOADS=python DENSITY_STEPS=24 DENSITY_HOLD_SECONDS=60 bash tests/accept.sh density` held 24 instances for 60 seconds and verified cleanup. Across 1,440 memory samples P50 was 36.5 MiB and P95 was 40.2 MiB. See `sustained` in the density data.

The node budget was 6144 MiB, with 256 MiB reserved per regular sandbox or 768 MiB per browser. Admission checks stopped the 32-sandbox and 16-browser tiers before launch. These short runs do not establish the physical capacity of the host.

### Pause, resume and fork

The [state measurements](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/main/docs/benchmarks/state-cost.json) cover one sample per size. Python filled a byte array before each pause. Each restore checked the array and a file. First result includes reconnection and the first verified Python response.

| Mode | Added payload (MiB) | Pause (ms) | Connect (ms) | First result (ms) |
| --- | ---: | ---: | ---: | ---: |
| Light sleep | 1 | 42 | 36 | 144 |
| Full checkpoint | 1 | 254 | 593 | 780 |
| Full checkpoint | 16 | 294 | 641 | 821 |
| Full checkpoint | 64 | 647 | 895 | 990 |

Forking ten children from a parent with a 1 MiB payload took 6679 ms and added 398.2 MiB across parent and child cgroups. Each branch changed its file and interpreter state independently. The parent retained both original values.

Stable releases run 12 serial cycles on GitHub Actions using installed artifacts and attach `startup.json` to the release. The release test measures a completed and verified command. The local table measures first output. The summary compares P50 only when the previous release profile matches.

## Sharing template memory on one worker

Workers compare the ordered OCI layer descriptors and root filesystem digest lists. Versions with different configurations can hard-link identical read-only root files on the same filesystem while keeping separate configurations. Lazy mounts are excluded as link sources. Workers unpack normally if the index is stale or linking fails. Existing duplicate directories are left intact.

In a newly built bundled Python template, place non-secret static data in the application artifact under `/app` or `/deps`. The following example reads a shared file at least one page long and edits a private view of its first page.

```python
import mmap
from opensandbox_memory import open_asset

path = "/deps/table.bin"
with open_asset(path) as table:
    original = table[0]
    with open_asset(path, copy_on_write=True, offset=0, length=mmap.PAGESIZE) as patch:
        patch[0] = original ^ 1
        assert table[0] == original
        assert patch[0] != original
```

Mappings default to read-only. Align `offset` to a page boundary. A `length` of zero maps through EOF. Only the private view sees edits. Closing the view discards them. Save persistent results to the work disk. For large ranges use a `memoryview` and release it before closing the mapping. Full slices, `read()` and deserialization create private copies. Rebuild old templates on the updated base image. This does not merge user heaps, secrets, work disks or physical memory across hosts. Quotas stay unchanged.

Run `SHARING_FORKS=10 bash tests/accept.sh sharing` on an isolated Linux worker with access to host `/proc/*/smaps`. Run `node tests/incremental-image.mjs` to verify file reuse across revisions and stale index fallback.

[Raw sample](benchmarks/sharing.json) from two instances of one template and ten forks of the first instance. Each touched all 16 MiB. We counted one file mapping per instance to avoid counting systrap tasks sharing an address space twice. Aggregate RSS was 192 MiB and proportional set size (PSS) totaled about 16 MiB. After a one-byte edit and full pause and restore, the full private mapping retained 14 MiB of shared pages. A separate single-page edit window preserved the complete 16 MiB shared view. Additionally reading the file into each Python heap increased aggregate cgroup `memory.current` by 194.3 MiB including runtime overhead. This single file-level experiment does not predict host capacity.
