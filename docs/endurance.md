# Sustained control-plane load

[Home](../README.md) · [Documentation](README.md) · [简体中文](endurance.zh-CN.md)

Use Node.js 22 or later from the repository root. Run `node tests/endurance-check.mjs` first. A temporary loopback service returns 503 for every third list request to check percentile ordering, failure thresholds and report redaction without contacting a real sandbox.

## Local readiness and list requests

Use the isolated environment from `tests/soak.mjs`. Preserve the launcher's `OPENSANDBOX_STATE`, `OPENSANDBOX_NAMESPACE` and `OPENSANDBOX_URL`. The script requires a randomized test schema and IPv4 loopback and checks the instance marker before reading demo.key. Never map production state into the test directory.

```sh
ENDURANCE_SECONDS=86400 ENDURANCE_CLIENTS=16 ENDURANCE_INTERVAL_MS=100 \
  ENDURANCE_MIN_BPS=9990 bash tests/accept.sh endurance
```

Each client alternates between /readyz and /v2/sandboxes, waiting the specified milliseconds after each response. Slower responses reduce throughput. For creation, execution, wake, release and physical resource reclamation, see `tests/benchmark.mjs` and `tests/soak.mjs`.

## Reports

Defaults are 3,600 seconds and four clients. Limits are seven days and 128 clients. Sampling excludes preflight checks. The runner atomically updates endurance-*.json under `OPENSANDBOX_REPORT_DIR` (default .cache) every 30 seconds and at completion. Retain the Git SHA, release digest, host specifications and report.

- metrics.all and phase endpoints group requests by start time. Availability divides successes by all requests including timeouts, HTTP errors, invalid content and transport failures. requestsPerSecond includes failures.
- P50, P95 and P99 use nearest rank for successes, with 1 ms buckets and a final bucket including values above 8,000 ms. maxMs retains the true maximum. Percentiles are null without successes.
- ENDURANCE_MIN_BPS sets minimum overall availability in basis points. The default 9990 means 99.90%. Missing the threshold or interrupting the test causes a nonzero exit. Both complete and passed must be true.

## Reproduce the single-host run

[Local results](benchmarks/local.json) include 36 raw creation and first-output timings and a separate short concurrent read test. Read latency cannot predict startup speed. After local installation run from the repository root.

```bash
bash tests/accept.sh local-startup
ENDURANCE_CLIENTS=8 ENDURANCE_INTERVAL_MS=120 ENDURANCE_SECONDS=120 bash tests/accept.sh endurance
```

Eight clients alternated readiness and list requests for 120 seconds. All 7,655 requests succeeded. P50 was 5 ms, P95 16 ms and P99 28 ms. These two read endpoints alone cannot establish sustained availability.
