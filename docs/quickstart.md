# Quickstart

[Home](../README.md) · [Documentation](README.md) · [简体中文](quickstart.zh-CN.md)

The console and built-in manual default to Simplified Chinese for Chinese browser locales and English for all others. A manual language selection overrides this default.

Run a sandbox on your own Ubuntu host, then control it from your laptop with the E2B JavaScript SDK. The server and the client can also run on the same machine.

## Runtime capabilities

Use the E2B SDK with gVisor sandboxes. Cache OCI templates and prewarm blank instances for repeated tasks. Workers scale CPU and memory with demand. Idle sessions can freeze or save encrypted checkpoints, then resume with files and variables intact. The egress proxy injects credentials by rule. Compose stores templates and snapshots in MinIO.

[Startup measurements](../tests/builds.mjs) on one Linux host took **406 ms on demand and 109 ms warm** with MinIO, and **675 ms on demand and 238 ms warm** with local storage. Each pair is a single run timed from the client’s create request to its response. Timing excludes pool preparation and the first command.

[Roadmap](../README.md#roadmap)

## Install the host

Start on a fresh Ubuntu 24.04 x86-64 machine with systemd, cgroup v2, internet access and sudo privileges. Allow at least 4 cores, 8 GiB RAM and 40 GiB free disk for the build and runtime. You can check cgroup v2 with `cat /sys/fs/cgroup/cgroup.controllers`. Look for `cpu`, `memory` and `pids`.

```bash
sudo apt-get update
sudo apt-get install -y git
git clone https://github.com/OpenSandbox-Labs/OpenSandbox.git
cd OpenSandbox
sudo bash install.sh
```

The [installer](../install.sh) installs dependencies, builds the Rust binaries and guest filesystem, starts PostgreSQL and Redis with Docker Compose, and launches the API, local gVisor worker and monitoring stack. It finishes with a [live SDK smoke test](../tests/ubuntu-smoke.mjs). Keep the checkout in place. Its private `.state/` directory contains deployment secrets.

```bash
sudo ./opensandbox doctor
curl -fsS http://127.0.0.1:18789/readyz
```

The readiness response should report `status=ready`, PostgreSQL and Redis up, and at least one worker.

## Connect from a laptop

Skip the tunnel if your browser runs on the server. Otherwise, run this on your laptop, replacing `user@server` with your SSH destination. Keep the terminal open.

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18789:127.0.0.1:18789 user@server
```

From the server checkout, generate a workspace login link.

```bash
sudo ./opensandbox link
```

Open the full URL, including the fragment, on your laptop. Generate a fresh link if it has expired. Use `sudo ./opensandbox admin` on the server for the operator console. Keep the default listener on loopback and never share login URLs.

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

Run these commands from the installation directory.

| Command | Purpose |
| --- | --- |
| `sudo ./opensandbox status` | Check running processes and service health. |
| `sudo ./opensandbox smoke` | Repeat the SDK test with the installation's local credentials. |
| `sudo ./opensandbox monitor status` | Inspect the monitoring stack. |
| `sudo ./opensandbox stop` | Stop the platform and its managed database containers. |
| `sudo ./opensandbox up` | Build and start the platform again using its existing state. |

If the console is unreachable, check `/readyz` on the server first, then on your laptop. If only the laptop fails, check the SSH tunnel and local port. If the SDK returns 401 or 403, check the workspace key, its permissions and both SDK URLs. For a disposable test host, `sudo ./opensandbox test` runs the regression suite and writes per-stage logs under `.cache/runs/`.

The command prefix is `./opensandbox`, environment variables use `OPENSANDBOX_*`, and the optional Rust CLI is `opensandboxctl`. Use a fresh installation for this naming scheme. Existing installation state, encrypted checkpoints and custom service units are not migrated automatically.
