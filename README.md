<a href="https://opensandbox-labs.github.io/OpenSandbox/"><img src="web/opensandbox.svg" alt="OpenSandbox" width="72"></a>

# OpenSandbox

English · [简体中文](README.zh-CN.md) · [Quickstart](docs/quickstart.md) · [Website](https://opensandbox-labs.github.io/OpenSandbox/) · [SDK compatibility](protocol-support.json)

OpenSandbox is a self-hosted sandbox runtime for AI agents. It runs commands and code in gVisor, gives each session a private workspace, and lets an agent reconnect after a pause. The control plane and worker are written in Rust.

Start with one Ubuntu machine. The default installer runs gVisor locally and uses Docker Compose for PostgreSQL and Redis. It requires neither KVM nor a Kubernetes cluster.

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

## What you can do

| Area | Capabilities |
| --- | --- |
| Execution | Run commands, use a terminal, read and write files, and execute code in a persistent interpreter context. |
| Sessions | Set timeouts, pause and reconnect, take snapshots, and attach storage volumes. |
| Compute | Pre-distribute template artifacts, reserve warm instances, and adjust CPU and memory within configured limits. |
| Networking | Allow selected HTTP(S) destinations, inject headers at the worker proxy, and preview authorized service ports. |
| Operations | Manage workspace keys and quotas, register workers, review events, and monitor the service with Prometheus and Grafana. |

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

The worker starts each sandbox with external networking disabled. Configured HTTP(S) clients can reach permitted destinations through the proxy. The default work disk uses tmpfs. Save important outputs to durable storage before deleting a sandbox.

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

## License

[MIT + NO CLAUDE (MITNC-1.0)](LICENSE) includes restrictions on use by Anthropic and other excluded parties. Third-party components retain their [original licenses](web/THIRD_PARTY.txt).
