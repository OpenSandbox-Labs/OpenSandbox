# Quickstart

[Home](../README.md) · [Documentation](README.md) · [简体中文](quickstart.zh-CN.md)

**Docker Compose is the recommended deployment.** Compose runs the API, both consoles, PostgreSQL, Redis, MinIO and monitoring. A gVisor worker runs on the same Linux host and executes sandbox workloads.

Use Ubuntu 24.04 x86-64 with systemd, cgroup v2, internet access and sudo. Allow 4 CPU cores, 8 GiB RAM and 40 GiB free disk. Install Git, curl, Docker Engine and Docker Compose v2.40 or later. The commands assume your account can run Docker.

For SSH worker enrollment, choose the [native installation](deployment/README.md#b-native-installation) instead. Use one installation method per host to avoid port conflicts.

## Start the control plane with Docker Compose

In **terminal 1**, use a fresh checkout. Pin the control plane and worker to the same release. Compose reads the image selection from the project’s `.env` on subsequent starts.

```bash
git clone --branch v1.0 --depth 1 https://github.com/OpenSandbox-Labs/OpenSandbox.git
cd OpenSandbox
echo 'OPENSANDBOX_IMAGE=opensandboxlabs/opensandbox:v1.0' >> .env
docker pull opensandboxlabs/opensandbox:v1.0
docker compose up -d --no-build --wait
curl -fsS http://127.0.0.1:18789/controlz
```

Check that `/controlz` returns `status: ready` with PostgreSQL and Redis up. At this point `workers: 0` is expected and `/readyz` returns HTTP 503.

## Start the host worker

In **terminal 2** on the same server, open the checkout created above. The installer builds the runtime and guest filesystem. Leave this terminal open while the foreground worker runs.

```bash
cd OpenSandbox
sudo bash install.sh compose-worker
```

Back in **terminal 1**, wait until the following check reports `status: ready` and at least one worker.

```bash
curl -fsS http://127.0.0.1:18789/readyz
```

## Connect from a laptop

Skip the tunnel if your browser runs on the server. Otherwise, run this on your laptop, replacing `user@server` with your SSH destination. Keep the terminal open.

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18789:127.0.0.1:18789 user@server
```

In terminal 1, generate a one-time workspace login link.

```bash
docker compose exec api opensandbox link
```

Open the complete URL, including the fragment. For the administrator console, run `docker compose exec api opensandbox admin`. Keep both links private.

## Run the SDK example

1. In **API Keys**, create a workspace key with metadata read, lifecycle, command execution and file access. A key restricted to an existing sandbox cannot create the first sandbox.
2. On the laptop, use Bash and Node.js 22 or later. Clone the repository there if needed, and run the following in its root. The SDK uses your local OpenSandbox endpoint for both management and sandbox traffic.

```bash
npm ci --prefix tests --ignore-scripts
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
node tests/quickstart.mjs
unset E2B_API_KEY
```

The [example](../tests/quickstart.mjs) writes three rows to a file, counts them with a shell command and stores a number in the interpreter. After pausing and reconnecting, it compares both results and prints `count=3`. It then releases the sandbox. The [SDK matrix](../protocol-support.json) lists the tested package versions and operation coverage.

## Operate the host

Check component status and API logs in terminal 1. The one-time initialization containers should exit with code 0. If readiness stays at 503, inspect the worker output in terminal 2.

```bash
docker compose ps -a
docker compose logs --tail 100 api
```

To stop, press Ctrl+C in terminal 2, then run `docker compose down` in terminal 1. Keep the named volumes and `.state/` directory. To restart, run `docker compose up -d --no-build --wait` and start the host worker again. See the [Compose guide](compose.md) for monitoring, backups and source builds.
