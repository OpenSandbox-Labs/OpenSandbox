# Release acceptance

[Home](../../README.md) · [简体中文](README.zh-CN.md)

The [console and built-in manual](../../docs/quickstart.md) default to Simplified Chinese for Chinese browser locales and English otherwise. A manual selection overrides this default.

Each TSV row defines one acceptance criterion. The filename groups criteria by module. The five tab-separated columns are submodule, feature, action and expected result, test stage, and required log text. The Chinese checklist is designed for desktop acceptance. A suite may exercise several criteria in one scenario.

Run the regression on a dedicated Linux installation with its database and Redis running. The test suite exercises service interruption and data recovery. Use a disposable installation and separate state directories for concurrent runs.

```sh
sudo env OPENSANDBOX_TEST_COMMIT="$(git rev-parse HEAD)" ./opensandbox test
# Set RUN_ID to the run directory name printed by the suite.
node tests/release/report.mjs ".cache/runs/${RUN_ID:?}" .cache/acceptance
```

Open the resulting HTML locally to filter by module, text, or unresolved results. The CSV contains the same rows. Neither file includes raw logs. Preserve the original run directory privately. A report can be generated during execution and returns a nonzero exit status while release checks remain open.

## Evidence rules

- The main run writes a summary and one log per stage. A passing stage alone does not check a row. Its named success text must also appear. The special marker `@exit` is for scripts whose successful exit implies all assertions ran.
- A dash indicates a missing independent test or environment. A skipped test does not count as a pass. Replace both dashes with a reproducible stage and its assertion before signing off.
- Supplemental tests write a `*.summary` with the same stage line format as tests/all.sh and a matching `<stage>.log`. Use the same revision and an empty report directory per campaign. Never overwrite failed results with a later run. Retest after fixes in a new run.
- The 72-hour check reads one endurance JSON from the report directory, requires completion, a nonempty measurement, at least 259200 seconds and the 99.90% target. This exercises the readiness and list endpoints only.
- A check mark records the evidence available for that criterion. A release additionally requires a successful full regression, isolated physical failover, the declared deployment profiles, and CI on the candidate revision. Do not tag a release from a partial report.

## Additional suites

| Scope | Entry points |
| --- | --- |
| Native networking | tests/accept.sh transparent, tests/outbound, tests/private-network.mjs |
| Build and distribution | tests/template-gvisor.sh, tests/template-isolated.sh, tests/template-attest.sh, tests/incremental-image.mjs, tests/lazy-image.sh |
| Storage | tests/juicefs.sh, tests/gc-live.sh, tests/gc-live.sh minio-data, tests/compose-artifacts.mjs |
| Recovery | tests/worker-takeover.sh, tests/auto-takeover.sh, tests/worker-artifacts.sh |
| High availability | tests/ha.sh, tests/redis-sentinel.sh, tests/event-shards-fdw.sh |
| Developer tools | tests/accept.sh manual, tests/vscode-host.cjs |
| Endurance | [Workload and thresholds](../../docs/endurance.md) |

See [fleet operations](../../docs/platform.md) for prerequisites. A same-host two-worker test cannot certify a physical host outage. The online GC test uses real PostgreSQL and MinIO with a test clock advanced by 25 hours. The production CLI always uses the system clock. SMTP loopback tests do not certify public email delivery.
