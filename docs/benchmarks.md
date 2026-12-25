# Sandbox startup benchmark

[简体中文](benchmarks.zh-CN.md)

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
