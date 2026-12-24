<a href="https://opensandbox-labs.github.io/OpenSandbox/"><img src="web/opensandbox.svg" alt="OpenSandbox" width="72"></a>

# OpenSandbox

English · [简体中文](README.zh-CN.md) · [Quickstart](docs/quickstart.md) · [Documentation](docs/README.md) · [Website](https://opensandbox-labs.github.io/OpenSandbox/) · [SDK compatibility](protocol-support.json) · [Roadmap](#roadmap)

The console and built-in manual default to Simplified Chinese for Chinese browser locales and English for all others. A manual language selection overrides this default.

OpenSandbox is a self-hosted sandbox runtime for AI agents. It runs commands and code in gVisor, gives each session a private workspace, and lets an agent reconnect after a pause. The control plane and worker are written in Rust.

Start with one Ubuntu machine. The default installer runs gVisor locally and uses Docker Compose for PostgreSQL and Redis. It requires no KVM.

## Core features

| Capability | How it works |
| --- | --- |
| **Warm starts** | Across 12 serial rounds on one gVisor host, median creation took **30.9 ms** and median time to first output was **90 ms** from the start of creation. |
| **Serverless scaling** | Set CPU and memory limits. The worker adjusts resources to local demand, pauses idle sessions and wakes them on access. |
| **Pause and resume** | Freeze processes for short waits. For longer pauses, encrypt memory and workspace data, release compute and reconnect with the same sandbox ID. |
| **Isolation and credentials** | Run behind gVisor without KVM. The worker injects credentials into matching HTTP(S) requests so agent code can call services without holding the key. |
| **E2B compatibility** | Use the E2B SDK to run commands and code, transfer files and reconnect to a session. |
| **Storage and operations** | Compose includes MinIO for templates and snapshots. Manage workers, workspaces and quotas in the console and monitor them with Prometheus and Grafana. |

[Reproduce the benchmark](tests/local-startup.mjs) with the E2B SDK. Warm P95 was 44.3 ms to create and 104.7 ms to first output. Median creation took 255.4 ms with a cached image and 255.6 ms from a filesystem snapshot. These single-host timings exclude image distribution and pool preparation. Hardware and load affect results. [See all 36 observations](docs/benchmarks/local.json).

[Native SDKs](sdk/README.md) · [Fleet operations](docs/platform.md) · [Networking](docs/networking.md) · [Template builds](docs/template-builds.md)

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

## Roadmap

Checked items are available on `main`. Version targets are tentative. See [Releases](https://github.com/OpenSandbox-Labs/OpenSandbox/releases) for published builds.

- [x] E2B SDK, CLI, gVisor isolation, terminal, files and persistent interpreters
- [x] OCI templates, worker cache, warm pools and encrypted checkpoints in MinIO
- [x] Serverless CPU and memory scaling, idle pause and automatic wake-up
- [x] HTTP(S) egress rules, credential injection and authorized port previews
- [x] Worker enrollment, workspace quotas, audit events, Prometheus and Grafana
- [x] **v0.2** Transparent egress, TCP/UDP policies and DNS controls
- [x] **v0.2** Connection pooling, HTTP/2, WebSocket, long-lived SSE and streaming uploads
- [x] **v0.2** Bandwidth limits, traffic metering and per-session network diagnostics
- [x] **v0.3** Build from Dockerfiles and import images from Docker Hub and OCI registries
- [x] **v0.3** [Rust SDK](docs/sdk.md), CLI and [VS Code remote development](docs/vscode.md)
- [x] **v0.4** On-demand takeover of paused remote checkpoints within a pool after worker loss
- [x] **v0.4** [Pool overcommit, shard selection and packing](docs/scheduling.md), [replicated APIs and database failover](docs/ha.md)
- [x] **v0.5** [Lazy mounts and layer reuse](docs/lazy.md), [incremental checkpoints, block deduplication and offline GC](docs/incremental.md)
- [x] **v0.5** [Cold page reclamation and scaling cooldown](docs/memory-reclaim.md)
- [x] **v0.6** Hybrid egress, DNS zones, live TCP and UDP rules and private workspace HTTP services
- [x] **v0.7** Scanned and signed isolated builds, OCI root filesystems, community recipes, canary templates and Python, TypeScript, Go and Rust clients
- [x] **v0.8** Periodic checkpoints, point-in-time restore, maintenance migration, JuiceFS mounts and snapshot quotas
- [x] **v0.9** Bitmap scheduling, pressure-aware overcommit, capacity forecasts and resource savings
- [x] **v1.0** Worker mTLS and reversible event migration across databases
- [ ] **v1.0** Cross-host failure drills and a 72-hour endurance run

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
