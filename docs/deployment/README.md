# Deployment handbook

[Docs](../README.md) · [简体中文](README.zh-CN.md)

## Choose a topology

| Goal | Deployment | Execution boundary |
| --- | --- | --- |
| First sandbox and SSH enrollment (recommended) | [Compose release](../quickstart.md) | MinIO and a systemd host worker, optional remote workers |
| Host API | Native installer | Host API and gVisor worker, PostgreSQL and Redis in Compose |
| Practice database failover | [HA lab](../ha.md) | Separate control plane only, no host ports published |

Choose one installation per host. For source builds, run commands from the repository root at the same release on server and client. Use a dedicated Ubuntu 24.04 x86-64 host with systemd, sudo, outbound network access, 4 cores, 8 GiB RAM and 40 GiB free disk. gVisor needs no KVM. Check for cpu, memory and pids below. For Compose source builds, provision Docker Engine and Compose v2.40+ first.

```bash
cat /sys/fs/cgroup/cgroup.controllers
```

Both source installers prepare a [signing publisher](../distribution.md#one-host). All workers load images on demand by default. Check [host requirements](../distribution.md#host-and-disk-checks) before installation.

## A. Compose and a host worker

For development only, use the following source build on a separate host. Use a local image tag to build this checkout. The [stack](../../compose.yaml) includes monitoring. The verification script needs Bash, curl and jq. Successful exits from init-config and init-artifacts are expected.

```bash
export OPENSANDBOX_IMAGE=opensandbox:local
docker compose up -d --build --wait
docker compose ps -a
bash tests/compose.sh
docker compose exec api opensandbox admin
```

In a second terminal on the same host, run the following and keep it open. The worker needs root for cgroups and mounts. Stop it with Ctrl+C before shutting down Compose. Restart it after upgrades, host reboots or artifact configuration changes.

```bash
sudo bash install.sh compose-worker
```

See the [Compose guide](../compose.md) for ports, generated credentials, monitoring and upgrades. Keep the Docker socket out of the API container.

For the published Docker Hub image, follow the [Compose quickstart](../quickstart.md).

## B. Native installation

[install.sh](../../install.sh) installs packages, builds Rust and the guest filesystem, starts services, then runs diagnostics and an SDK smoke test. Keep the checkout and protect its .state directory. Repeat the smoke test after changes.

```bash
sudo bash install.sh
sudo ./opensandbox status
sudo ./opensandbox admin
# Verify changes
sudo ./opensandbox doctor
sudo ./opensandbox smoke
```

## Secure access and verification

Keep listeners on loopback. For a remote installation, run the tunnel on the laptop and open the complete one-time administrator link there. On first access, [set up the workspace](../quickstart.md#connect-from-a-laptop) and save its API key. Keep links out of logs. For shared access use an authenticated HTTPS reverse proxy. Restrict [egress](../networking.md) before admitting untrusted jobs.

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18789:127.0.0.1:18789 user@host
```

From another terminal, check both endpoints in order. If controlz fails, inspect the API, PostgreSQL and Redis. If only readyz fails, inspect worker startup and heartbeats. Compose waits for controlz, so a healthy API can still have zero workers.

```bash
curl -fsS http://127.0.0.1:18789/controlz
curl -fsS http://127.0.0.1:18789/readyz
```

Use the setup key or issue a workspace key in **API Keys** with metadata read, lifecycle, commands and files permissions. Avoid binding it to an existing sandbox. Run this on the client with Bash and Node.js 22+.

```bash
npm ci --prefix tests --ignore-scripts
(
  export OPENSANDBOX_URL=http://127.0.0.1:18789
  read -rsp 'Workspace API key: ' E2B_API_KEY && echo
  export E2B_API_KEY
  node tests/quickstart.mjs
)
```

Expect **count=3**. The [E2B test](../../tests/quickstart.mjs) checks files, shell exit codes and JavaScript state across pause and reconnect. For 401 or 403, check key scope and both SDK endpoints in the [quickstart](../quickstart.md).

## Add a worker to a native deployment

1. Run `sudo ./opensandbox admin` and open the private administrator link. Prepare a trusted host reachable over SSH with password login and root or sudo access. Verify its identity before enrollment. The [enrollment script](../../deploy/worker-ssh.sh) accepts a new host key on first connection.
2. In the administrator console, select the target pool and supply the host IP, SSH port, user and password. Allow SSH forwarding. Enrollment installs a restricted key and a systemd tunnel for worker and dependency traffic. Keep database ports private.
3. Confirm the new worker's heartbeat, pool and capacity. Create a test sandbox and verify its assigned worker before counting the node as tested. An existing worker can satisfy readyz. Review [scheduling](../scheduling.md) and [mTLS rotation](../platform.md) before expansion.

## Production rollout limits

- Stop writes and back up PostgreSQL, state, artifact credentials and object data together. Test restoration before upgrading. Single-host volumes cannot survive host loss on their own.
- Start with one pool. Reserve spare capacity and test drain and restore with compatible workers, shared storage and the same protected recovery key. Local volume mounts and node-local inputs prevent migration. Shared volumes require a compatible JuiceFS mount at the destination. Work since the selected checkpoint can be lost.
- [Migrate old images and approved application packages](../distribution.md#upgrade-an-existing-pool) on the publisher. Verify the scope, signature, first command and session restore on one worker before expanding.
- Check metrics and alert delivery, then repeat the SDK test. Halt expansion on errors. The [HA lab](../ha.md) exercises container failover on one host. Run a [separate physical host drill](../../tests/release/README.md) before relying on cross-host recovery. Run the [load test](../endurance.md) separately if you need concurrency measurements.
