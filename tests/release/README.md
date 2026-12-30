# Release acceptance

[Home](../../README.md) · [简体中文](README.zh-CN.md)

The Linux regression uses an ephemeral key pair and isolated cache to test signed local mounts, trusted migration, incremental downloads and corruption handling. The incremental test uses a loopback HTTP object store simulator. The benchmark consistency stage checks stored data. See the [distributed image test guide](../distribution/README.md) for four-host failures and offline reads.

The [console](../../docs/quickstart.md) defaults to Simplified Chinese for Chinese browser locales and English otherwise. The user guide opens the documentation site in the selected language.

Each TSV row defines one acceptance criterion. The filename groups criteria by module. The five tab-separated columns are submodule, feature, action and expected result, test stage, and required log text. The Chinese checklist is designed for desktop acceptance. A suite may exercise several criteria in one scenario.

Run the regression on a dedicated Linux installation with its database and Redis running. The test suite exercises service interruption and data recovery. Use a disposable installation and separate state directories for concurrent runs.

```sh
# Include the runsc interoperability check for the release adapter.
bash deploy/build-control.sh
sudo env OPENSANDBOX_TEST_COMMIT="$(git rev-parse HEAD)" ./opensandbox test
# Set RUN_ID to the run directory name printed by the suite.
node tests/release/report.mjs ".cache/runs/${RUN_ID:?}" .cache/acceptance
```

Open the resulting HTML locally to filter by module, text, or unresolved results. The CSV contains the same rows. Neither file includes raw logs. Preserve the original run directory privately. You can generate a report during execution. A nonzero exit code indicates an incomplete or failed regression or checklist.

## Evidence rules

- The main run writes a summary and one log per stage. A passing stage alone does not check a row. Its named success text must also appear. The special marker `@exit` is for scripts whose successful exit implies all assertions ran.
- A dash indicates a missing independent test or environment. A skipped test does not count as a pass. Replace both dashes with a reproducible stage and its assertion before signing off.
- Supplemental tests write a `*.summary` with the same stage line format as tests/all.sh and a matching `<stage>.log`. Use the same revision and an empty report directory per campaign. Never overwrite failed results with a later run. Retest after fixes in a new run.
- Check off only verified cases. Before tagging, pass the release-specific tests, main regression suite and CI for the candidate commit. List unverified cases in the release notes.

## Additional suites

| Scope | Entry points |
| --- | --- |
| Native networking | tests/accept.sh transparent, tests/outbound, tests/private-network.mjs |
| Build and distribution | tests/template-gvisor.sh, tests/template-isolated.sh, tests/template-attest.sh, tests/registry-minio.sh lazy-sdk |
| Storage | tests/juicefs.sh, tests/gc-live.sh, tests/gc-live.sh minio-data, tests/compose-artifacts.mjs |
| Recovery | tests/worker-takeover.sh, tests/auto-takeover.sh, tests/worker-artifacts.sh, tests/worker-artifacts.sh offline (`worker-artifacts-offline`) |
| High availability | tests/ha.sh, tests/redis-sentinel.sh, tests/event-shards-fdw.sh |
| Developer tools | tests/accept.sh manual, tests/vscode-host.cjs |

The default regression uses `local` mode and requires no NBD. On a dedicated host with NBD and dm-clone, set `LAZY_SDK_TEST=s3 LAZY_ROUNDS=5` to add the `lazy-sdk` stage. Two workers on the same host use a dedicated MinIO instance. Each round retains the base system, clears the target worker’s private application cache, verifies the file hash returned by the first E2B command and measures the bytes served by Range requests for the application pack.

See [fleet operations](../../docs/platform.md) for prerequisites. A same-host two-worker test cannot certify a physical host outage. The online GC test uses real PostgreSQL and MinIO with a test clock advanced by 25 hours. The production CLI always uses the system clock. SMTP loopback tests do not certify public email delivery.

## External acceptance

Use dedicated resources. Keep the log and stage summary with the matching run and retain failed attempts separately.

- **gmail-live**. Configure a Gmail sender on an isolated deployment. Request a login code for a controlled inbox. Match the time, recipient and subject. Record `PASS Gmail 验证码投递且收件箱已确认` only after the recipient or inbox confirms delivery. Record the time and confirmation method, never the code. Test namespaces use loopback mail and cannot satisfy this check.
- **ssh-fleet**. Prepare a disposable Ubuntu worker. Independently verify its address and SSH host key. Keep a mode-0600 JSON file with `ip`, `port`, `username` and `password` outside the repository. Set `OPENSANDBOX_SSH_FILE` to its path and `OPENSANDBOX_DISPOSABLE_SSH_IP` to the verified IPv4 address. Run `bash tests/accept.sh ssh-fleet`. This installs services, pauses scheduling and disconnects the test tunnel. Destroy the host and credentials after the drills.
- **resource-density**. Use two independent test namespaces for the [hour-long density runs](../../docs/benchmarks.md). Keep the two JSON files and their sample logs. Run `node tests/release/density.mjs "$IDLE" "$LIGHT"` and check the exit status and log.
- **pressure-physical**. Use the dedicated hosts and inputs of the power-loss drill below. First run `PRESSURE_ROUNDS=10 bash tests/physical-takeover.sh pressure`. No power change is needed. Save the log and `pressure-physical.json`. A single-host result is insufficient.
- **physical-takeover**. Use two dedicated hosts in separate failure domains. On the receiving host, place the source instance ID, IPv4 address, SSH key, verified host key and receiving instance ID in `.cache/physical-input/{source.id,source.ip,source.key,known_hosts,target.id}`. Restrict access to the operator. Run `bash tests/physical-takeover.sh` after the SSH drill. The script starts a private object store. The source worker starts with an empty cache and a verification key, then fetches and mounts the signed base image. For each power request in `.cache/physical-<source ID>/`, check the instance against your disposable inventory, stop or start it out of band, wait for the cloud status, then copy the corresponding `.request` to `.ack`. Never acknowledge a simulated outage.

## Startup regression

After Compose smoke, CI runs the [SDK benchmark](../../docs/benchmarks.md) on the installed stack. It keeps the first cycle and runs serially without clearing caches, 12 times per PR and release. Download `startup.json` from the startup-report artifact or the published release. The summary compares stage medians against the latest other stable release with a matching profile when available. At this scale p99 is the maximum. A stage median rising by both more than 35% and more than 50 ms blocks the image and Worker jobs. A failed cycle or cleanup fails the job.
