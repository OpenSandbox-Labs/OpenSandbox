<a href="https://opensandbox-labs.github.io/OpenSandbox/"><img src="web/opensandbox.svg" alt="OpenSandbox" width="72"></a>

# OpenSandbox — A self-hosted, serverless sandbox runtime for AI agents.

English · [简体中文](README.zh-CN.md) · [Quickstart](docs/quickstart.md) · [Documentation](docs/README.md) · [Website](https://opensandbox-labs.github.io/OpenSandbox/) · [SDK compatibility](protocol-support.json)

Run agent code in isolated gVisor sessions on your own Linux hosts. The Rust control plane schedules sessions across workers, which scale CPU and memory locally as demand changes.

Start with one Ubuntu machine. The default installer runs gVisor locally and uses Docker Compose for PostgreSQL and Redis. It requires no KVM.

## Core features

| Capability | How it works |
| --- | --- |
| [OCI templates](docs/template-builds.md) | Build from a Dockerfile or import a registry image, then prewarm blank sandboxes for that template. |
| [Warm starts](docs/implementation/runtime.md) | Across 12 serial rounds on one gVisor host, median creation took **30.9 ms** and median time to first output was **90 ms** from the start of creation. |
| [Serverless scaling](docs/implementation/runtime.md) | Set CPU and memory limits. The worker adjusts resources to local demand, pauses idle sessions and wakes them on access. |
| [Pause and resume](docs/platform.md) | Freeze processes for short waits. For longer pauses, encrypt memory and workspace data and release compute. With shared checkpoints and recovery keys, an eligible host in the same pool can restore the session under its original ID. |
| [Isolation and credentials](docs/networking.md) | Run behind gVisor without KVM. The worker injects credentials into matching HTTP(S) requests so agent code can call services without holding the key. |
| [E2B compatibility](docs/sdk.md) | Use the E2B SDK to run commands and code, transfer files and reconnect to a session. [Native clients](sdk/README.md) cover Python, TypeScript, Go and Rust. |
| [Storage and operations](docs/operations/README.md) | Compose includes MinIO for templates and snapshots. Manage workers, workspaces and quotas in the console and monitor them with Prometheus and Grafana. |

[Reproduce the benchmark](tests/local-startup.mjs) with the E2B SDK. Warm P95 was 44.3 ms to create and 104.7 ms to first output. Median creation took 255.4 ms with a cached image and 255.6 ms from a filesystem snapshot. These single-host timings exclude image distribution and pool preparation. Hardware and load affect results. [See all 36 observations](docs/benchmarks/local.json).

## Docker Compose

On x86-64 Linux with Docker Engine and Compose v2, run these commands from the repository root. This starts the API, consoles, PostgreSQL, Redis, MinIO, two exporters, Prometheus, Alertmanager and Grafana. The host worker runs separately so the control plane does not require privileged containers.

```bash
docker compose up -d --build --wait
docker compose exec api opensandbox link
docker compose exec api opensandbox admin
```

Compose builds the current checkout. The worker publishes OCI templates and encrypted session checkpoints to a private MinIO bucket. To execute sandboxes, run `sudo bash install.sh compose-worker` in another terminal on the same Ubuntu 24.04 host. See the [Compose guide](docs/compose.md) for monitoring, tuning and upgrades. Choose one installation method per host.

## Quickstart

Use a fresh Ubuntu 24.04 host with cgroup v2 and outbound internet access. We recommend x86-64, 4 CPU cores, 8 GiB of RAM and 40 GiB of free disk space. The installer runs as root, installs system packages, builds the runtime, starts the services and runs a smoke test.

```bash
git clone https://github.com/OpenSandbox-Labs/OpenSandbox.git
cd OpenSandbox
sudo bash install.sh
sudo ./opensandbox link
```

Open the one-time URL printed by the last command. For a remote host, [forward the console port over SSH](docs/quickstart.md#connect-from-a-laptop) first. Run `sudo ./opensandbox admin` for a separate administrator link. Treat both URLs as credentials.

## Run a task with the E2B SDK

From a client checkout, [create a workspace API key](docs/quickstart.md#run-the-sdk-example) and install the pinned SDK packages. The example writes a file, runs a shell command and stores a JavaScript variable. It pauses the sandbox, reconnects to the same ID and checks that the file and variable agree.

```bash
npm ci --prefix tests --ignore-scripts
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
node tests/quickstart.mjs
unset E2B_API_KEY
```

Expected output is `count=3`. The [runnable example](tests/quickstart.mjs) releases its sandbox in a `finally` block. See the [compatibility matrix](protocol-support.json) for supported E2B operations and limitations.

## [Technical documentation](docs/README.md)

| Guide | Topics |
| --- | --- |
| [Deployment](docs/deployment/README.md) | Choose a native or Compose installation, enroll SSH workers and verify it with E2B. |
| [Operations](docs/operations/README.md) | Monitor alerts and capacity, drain workers, back up data and roll back upgrades. |
| [Troubleshooting](docs/troubleshooting/README.md) | Use probes, request IDs, logs and metrics to investigate creation failures, stalled requests and storage errors. |
| [Implementation](docs/implementation/README.md) | Trace an API request into gVisor and explore quota reservations, placement, [session scaling and recovery](docs/implementation/runtime.md). |

## How it works

```text
E2B SDK / CLI / console
           │
      Rust gateway ───── PostgreSQL + Redis
           │
       Worker pool ───── HTTP(S) egress proxy
           │
     gVisor sandbox
     read-only root + private workspace
```

By default, HTTP(S) clients reach permitted destinations through the proxy. Optional [native networking](docs/networking.md) allows direct TCP and UDP traffic. Direct connections bypass proxy credential injection. The default work disk uses tmpfs. Save important outputs to durable storage before deleting a sandbox.

## Development

| Path | Contents |
| --- | --- |
| [src/](src/) | API, scheduler, worker, network proxy and lifecycle management |
| [guest/](guest/) | In-sandbox command, file and interpreter services |
| [client/](client/) | Rust client and `opensandboxctl` |
| [web/](web/) | User console, administrator console and built-in help |
| [deploy/](deploy/) | Node provisioning, monitoring and service management |
| [tests/](tests/) | SDK, browser, integration and recovery tests |

Run `node tests/protocol.mjs` for an offline contract check. On a dedicated installed Ubuntu host, run `sudo ./opensandbox test` for the full regression suite. It starts services and exercises failure recovery. See [operations and troubleshooting](docs/quickstart.md#operate-the-host).

[Release acceptance checklist and report generator](tests/release/)

## License

[MIT + NO CLAUDE (MITNC-1.0)](LICENSE) includes restrictions on use by Anthropic and other excluded parties. Third-party components retain their [original licenses](web/THIRD_PARTY.txt).
