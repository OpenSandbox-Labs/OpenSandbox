<a href="https://opensandbox-labs.github.io/OpenSandbox/"><img src="web/opensandbox.svg" alt="OpenSandbox" width="72"></a>

# OpenSandbox — A self-hosted, serverless sandbox runtime for AI agents.

English · [简体中文](README.zh-CN.md) · [Quickstart](docs/quickstart.md) · [Documentation](docs/README.md) · [Website](https://opensandbox-labs.github.io/OpenSandbox/) · [SDK compatibility](protocol-support.json)

Run agent code in isolated gVisor sessions on your own Linux hosts. The Rust control plane schedules sessions across workers, which scale CPU and memory locally as demand changes.

Start on one Ubuntu host with Docker Compose and a local gVisor worker. No KVM is required.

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

## Quickstart with Docker Compose

**Docker Compose is the recommended deployment.** Compose runs the API, both consoles, PostgreSQL, Redis, MinIO and monitoring. A gVisor worker runs on the same Linux host and executes sandbox workloads.

On Ubuntu 24.04 x86-64 with Docker Engine and Compose v2.40+, run in terminal 1.

```bash
git clone --branch v1.0 --depth 1 https://github.com/OpenSandbox-Labs/OpenSandbox.git
cd OpenSandbox
echo 'OPENSANDBOX_IMAGE=opensandboxlabs/opensandbox:v1.0' >> .env
docker pull opensandboxlabs/opensandbox:v1.0
docker compose up -d --no-build --wait
curl -fsS http://127.0.0.1:18789/controlz
```

In terminal 2 on the same host, start the worker and keep it running.

```bash
cd OpenSandbox
sudo bash install.sh compose-worker
```

In terminal 1, wait for a ready worker and open the login URL.

```bash
curl -fsS http://127.0.0.1:18789/readyz
docker compose exec api opensandbox link
```

[Quickstart and SSH access](docs/quickstart.md) · [Compose configuration](docs/compose.md) · [Native installation for remote workers](docs/deployment/README.md#b-native-installation)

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

Run `node tests/protocol.mjs` for an offline contract check. On a dedicated installed Ubuntu host, run `sudo ./opensandbox test` for the full regression suite. It starts services and exercises failure recovery. See [native installation](docs/deployment/README.md#b-native-installation).

[Release acceptance checklist and report generator](tests/release/)

## License

[MIT + NO CLAUDE (MITNC-1.0)](LICENSE) includes restrictions on use by Anthropic and other excluded parties. Third-party components retain their [original licenses](web/THIRD_PARTY.txt).
