# Troubleshooting OpenSandbox

[Documentation](../README.md) · [简体中文](README.zh-CN.md)

For the [Compose release](../quickstart.md), run Docker commands from `/opt/opensandbox/current` on the Linux host with the deployment’s environment and Docker permissions. For [source installations](../deployment/README.md), use the checkout root. Substitute your configured ports for the loopback defaults. Only one installation can use those ports.

## 1. Console unreachable or create fails

```bash
base=http://127.0.0.1:18789
for path in controlz readyz; do
  curl -q --noproxy '*' -sS --max-time 10 -w '\n%{http_code}\n' "$base/$path"
done
sudo ss -ltnp | grep -E ':(18789|15432|16379|19000) '
```

- Connection refused or HTTP 000 means no HTTP response. Check the listener and port owner before starting a second service. If local requests succeed, reconnect the [SSH tunnel](../quickstart.md#connect-from-a-laptop) and retry locally on the laptop.
- If controlz fails over HTTP, inspect API, PostgreSQL and Redis below. If only readyz fails and controlz reports zero workers, restore the worker first.
- Repeat both probes. Expect HTTP 200, status ready, postgres and redis up and workers above zero. This still leaves placement and actual execution to verify.

## 2. Native installation stops or worker disappears

```bash
uname -m
cat /sys/fs/cgroup/cgroup.controllers
df -h . /var/lib
df -i .
sudo ./opensandbox status
sudo ./opensandbox doctor
sudo find .state/runs -name '*.log' -type f
```

Use Ubuntu 24.04 x86-64 with systemd and cgroup v2. Missing cpu, memory or pids requires fixing the host first. Free disk blocks or inodes if exhausted. Inspect the newest relevant role-port log locally with sudo tail -n 80. A missing runsc or guest root indicates an incomplete build. Rerun sudo bash install.sh for an interrupted installation. For an installed but stopped stack use sudo ./opensandbox up. Verify with doctor, then sudo ./opensandbox smoke to exercise a real sandbox.

## 3. Compose is up but has no worker or artifacts fail

```bash
docker compose version
docker compose ps -a
docker compose logs --since 10m --tail 80 api pg redis init-config init-artifacts minio
curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:19000/minio/health/ready
```

Use Compose v2.40+. Exit 0 is normal for init-config and init-artifacts. For other exits inspect the first failing service, resolve port or volume access errors and rerun docker compose up -d --wait. Preserve volumes. MinIO readiness should return 200. Anonymous listing returning 403 is expected. For authenticated failures check that API and worker agree on endpoint and bucket. Keep the bucket private.

For the release, check `sudo systemctl status opensandbox-compose-worker.service` and `sudo journalctl -u opensandbox-compose-worker.service -n 100`. Only use the following foreground worker for a source build.

```bash
sudo bash install.sh compose-worker
```

Repeat section 1. Run `bash tests/compose.sh` from a matching source checkout if available, then run the [SDK example](../quickstart.md#run-the-sdk-example). For storage incidents retry the failed template or snapshot operation as well.

Check [image distribution](../distribution.md) and the worker’s current report for the image digest and scope. In `lazy` mode missing blocks can remain after the first command succeeds. Missing signatures or failed mounts stop startup. [Migrate an older image](../distribution.md#upgrade-an-existing-pool) on the publisher. For a signature, digest or I/O error, verify the trusted public key and source objects before retrying. Keep verification enabled.

## 4. Ready but requests fail or stall

Check [live diagnostics](../diagnostics.md) for an existing sandbox. Set OPENSANDBOX_URL, E2B_API_KEY and SID privately. Use a matching source checkout to build the client as described there.

```bash
client/target/debug/opensandboxctl diagnostics "$SID" --count 3 --interval 2
curl -fsS http://127.0.0.1:19101/metrics |
  grep -E '^opensandbox_(pool_saturated|pool_missing_samples|quota_max_ratio|request_stage_ms|lifecycle_ms)'
```

- **401/403** Check the SDK endpoint, workspace and key permissions. Diagnostics needs read and execute access. Retry with a scoped key for the correct workspace and confirm the target is readable.
- **Create rejected** Compare the error with workspace quota and [pool](../scheduling.md) membership, drain status and limits. Missing samples warrant checking telemetry before interpreting saturation. Release unused capacity or select an eligible pool. Verify with one create and command.
- **No processes or resources** Check state and sleepMode first. Null is expected while paused or lightly asleep. Sampling does not wake the guest. Resume intentionally and check a fresh timestamp and command output. For slow requests compare stage and lifecycle p95 with the failure window.
- **Outbound timeout** Loopback is the default. Inspect network mode, recent events and queued time. Null proxy counters are normal for isolated and transparent modes. Correct the specific destination or rate in the [network policy](../networking.md), then retry the same destination from the guest.

## 5. Resume fails or state is missing

Record the sandbox ID and the `x-request-id` response header. In the administrator console, correlate the sandbox history with audit events for pauses, worker changes and resume attempts. Keep investigating the original ID.

| Symptom | Check and remedy | Verify |
| --- | --- | --- |
| State is `running` but work has stopped | Check for `sleepMode=light` and inspect the auto-resume policy. Connect explicitly. A light freeze alone provides no recovery point after host loss. | Confirm the light-sleep flag clears and read a previous interpreter variable. |
| Files survived but variables disappeared | A `filesystem` pause restores only the work disk on explicit connect. If execution state matters, select `full` on a network mode that supports memory checkpoints. | Check the file and the in-memory value independently before rewriting either. |
| Full restore was rejected | Check pool capacity and concurrency limits, image digest, mounts, checkpoint objects and recovery keys in that order. Retain the recovery point. Avoid clearing caches or deleting individual chunks. | After repairing dependencies, reconnect to the same ID. Verify files and process state, then check external volumes and connections separately. |

See [session runtime](../implementation/runtime.md) and [backup and restore](../operations/README.md#backup-and-restore).

## 6. Missing charts and incident evidence

Open http://127.0.0.1:19090/targets on the host. For Compose check all four targets and the last scrape error. Restore the failed exporter or listener and verify the next scrape is up and metrics return. Missing data does not imply zero load.

Record UTC time (`date -u`), the current release (`sudo opensandbox-release check`) or source revision (`git rev-parse HEAD`), deployment mode, failing operation, HTTP status, request ID, probe results and redacted log excerpts around the failure. Include the retest outcome. Remove tenant identifiers, destinations and payloads. Never attach .state, environment dumps, login links, headers, keys or raw logs.
