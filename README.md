<a href="https://opensandbox-labs.github.io/OpenSandbox/"><img src="web/opensandbox.svg" alt="OpenSandbox" width="72"></a>

# OpenSandbox — A self-hosted, serverless sandbox runtime for AI agents.

[![CI](https://github.com/OpenSandbox-Labs/OpenSandbox/actions/workflows/ci.yml/badge.svg)](https://github.com/OpenSandbox-Labs/OpenSandbox/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/OpenSandbox-Labs/OpenSandbox)](https://github.com/OpenSandbox-Labs/OpenSandbox/releases)
[![License](https://img.shields.io/badge/license-MITNC--1.0-blue)](LICENSE)
[![Stars](https://img.shields.io/github/stars/OpenSandbox-Labs/OpenSandbox)](https://github.com/OpenSandbox-Labs/OpenSandbox/stargazers)
[![Docker pulls](https://img.shields.io/docker/pulls/opensandboxlabs/opensandbox)](https://hub.docker.com/r/opensandboxlabs/opensandbox)

English · [简体中文](README.zh-CN.md) · [Website](https://opensandbox-labs.github.io/OpenSandbox/) · [Documentation](https://opensandbox-labs.github.io/OpenSandbox/docs/) · [Examples](examples/README.md) · [E2B compatibility](protocol-support.json)

Give each agent a private Linux workspace to run code, edit files and drive Chromium. Start on one Ubuntu host without KVM, then add workers as more agents come online.

![OpenSandbox demo](site/demo.gif)

## Why OpenSandbox?

A coding agent may spend seconds running tests and minutes waiting for a review. Keeping a process alive throughout that wait ties up memory. Starting over loses the interpreter state. OpenSandbox can checkpoint the session, release compute and resume under the same sandbox ID. You control where the code runs and where the checkpoint lives.

## Features

- **[Read-only image sharing](docs/implementation/distribution.md).** On the main branch, every template uses [signed distribution](docs/distribution.md). Templates in one workspace can share identical files even at different paths. Public templates share files in a separate scope.
- **First command.** [Create and execute in one request](docs/diagnostics.md) with a bounded command and inspect its exit status.
- **[Image loading](docs/lazy.md) and startup.** Workers read images on demand by default and fill the cache in the background. On multiple hosts, optional peer transfers reduce origin traffic. Workers refill warm pools based on recent demand. Inspect [startup stages](docs/diagnostics.md) in the console.
- **Parallel branches.** Use E2B `fork()` to branch from the same execution point, handle per-branch failures and trace ancestry. [Benchmark startup and cloning](docs/benchmarks.md).
- **Shared template data.** Map read-only assets across local sandboxes and Fork branches. Use a private window for edits. [Python example and memory measurements](docs/benchmarks.md#sharing-template-memory-on-one-worker).
- **Reproducible environments.** Build [templates from Dockerfiles](docs/template-builds.md), [import Docker images](docs/docker-images.md) or supply an [OCI layout](docs/templates.md#direct-import). Imports are enabled by default. Subject to workspace policy, workspace owners and clients with unrestricted workspace keys can import compatible images. OpenSandbox pins each tag to a digest, runs your initialization command and checks readiness before publishing the template.
- **[Persistent volumes](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/volumes.html).** Each sandbox writes to its own work disk. Mount a volume to keep files beyond the life of a sandbox. Image sharing leaves these writes untouched.
- **Elastic sessions.** Workers adjust CPU and memory within configured limits. Freeze processes for short waits or save an encrypted checkpoint of memory and workspace files for longer pauses.
- **Memory pressure protection.** Set CPU, memory and disk overcommit per pool. [Move idle sandboxes](docs/pressure-management.md) to a compatible worker before a node runs out of memory. Checkpoint and restore keep the sandbox ID, process state and work disk, with a brief interruption.
- **Controlled network access.** The [egress proxy](docs/networking.md) injects credentials into matching HTTP(S) requests so agent code can call an API without reading its key.
- **SDKs and operations.** Use supported [E2B operations](docs/guides/e2b.md) or [native SDKs](sdk/README.md) for Python, TypeScript, Go and Rust. Manage workspace quotas in the console and track capacity in Grafana.

### Install a native SDK

[Choose one command to install from a public registry without a checkout.](sdk/README.md)

```bash
python -m pip install opensandbox-labs
npm install @opensandbox-labs/sdk
go get github.com/OpenSandbox-Labs/OpenSandbox/sdk/go/v2@latest
cargo add opensandbox-sdk
```

The [native Git API (v1.3.0)](sdk/README.md) runs Git inside the sandbox. The E2B example below installs the official E2B SDK separately.

## Install in one command

The command below installs the published **v2.0.0**, where signed distribution is opt-in. For the main branch, [build from source](docs/compose.md) and [migrate existing images](docs/distribution.md#upgrade-an-existing-pool) before using old templates.

Use a dedicated Ubuntu 24.04 x86-64 server with systemd, cgroup v2, 4 CPU cores, 8 GiB RAM and 40 GiB free disk. The installer starts Docker Compose services and a host gVisor worker.

```bash
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v2.0.0/deploy/install-release.sh | sudo bash -s -- install v2.0.0
```

Run `sudo opensandbox-release admin` on the server. Open the private link, create a workspace and save its API key. For remote access, [set up an SSH tunnel](docs/quickstart.md) first.

## Run a task with E2B

In an empty directory with Bash and Node.js 22.19 or later, run the following. It writes a file, counts its lines and prints `count=3`, then releases the sandbox.

```bash
npm install --prefix . --ignore-scripts --save-exact e2b@2.68.0
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
E2B_API_KEY="$E2B_API_KEY" node --input-type=module <<'JS'
import { Sandbox } from 'e2b'

const url = 'http://127.0.0.1:18789'
const box = await Sandbox.create('node', {
  apiKey: process.env.E2B_API_KEY, apiUrl: url, sandboxUrl: url
})
try {
  await box.files.write('items.txt', '120\n80\n60\n')
  const result = await box.commands.run('wc -l < items.txt')
  console.log('count=' + result.stdout.trim())
} finally {
  await box.kill()
}
JS
unset E2B_API_KEY
```

Try the [pause and reconnect example](tests/quickstart.mjs) to verify that files and interpreter variables survive a pause.

## Architecture

[Technical documentation](https://opensandbox-labs.github.io/OpenSandbox/docs/architecture/) · [User guide](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/) · [Configuration](https://opensandbox-labs.github.io/OpenSandbox/docs/configuration/)

<img src="docs/diagrams/overview.svg" alt="OpenSandbox runtime architecture" width="900">

The Rust control plane schedules sessions across workers. Each worker runs gVisor sandboxes with a read-only root and a private workspace. On the main branch, ComposeFS maps paths to EROFS packs and dm-verity checks blocks on read. The default work disk uses tmpfs, so export important files before deleting a sandbox. Recovery on another eligible worker in the same pool requires shared checkpoints and recovery keys.

## Startup benchmarks

<!-- distribution -->
**v2.0.0 on-demand startup**. Two workers had a full copy in the same zone. We cleared the third worker’s distribution cache before each of 10 serial trials. A native command checked a 10 GiB file’s size and returned verified output in **898 ms** at P50 and 946 ms at P95. Network receive traffic up to that point peaked at 1.05% of 10 GiB. In a separate full download of the added pack, two direct peers reduced pack and large verity-tree bytes from origin by 99.22%. [Method and limitations](tests/distribution/README.md) · [Raw samples](docs/benchmarks/distribution-v2.0.0.json)
<!-- /distribution -->

<!-- benchmarks -->
![Median time to verified command output](site/benchmark.svg)

First v1.9.0 source build run, 100 serial trials per path in milliseconds. Timings end at verified output except for API return and pause confirmation. Native execution takes one request and E2B takes two. Pool preparation and image transfer are excluded. Baseline from the v1.8.0 source build. One Linux host with 8 logical CPUs and 30.4 GiB RAM.

| Operation | v1.8.0 P50 | v1.8.0 P95 | v1.9.0 P50 | v1.9.0 P95 |
| --- | ---: | ---: | ---: | ---: |
| Warm create, API return | 14.98 | 22.09 | 15.62 | 19.67 |
| Warm + native first command | 43.95 | 64.89 | 45.50 | 65.85 |
| Warm + E2B first command | 53.65 | 89.38 | 52.22 | 81.35 |
| Cold start, cached image | 171.09 | 251.99 | 182.09 | 240.21 |
| Live Fork, one child | 275.02 | 318.98 | 271.78 | 324.66 |
| Full pause | 49.75 | 71.82 | 49.32 | 69.63 |
| Full restore | 224.29 | 268.49 | 219.18 | 262.18 |
| Light sleep | 18.36 | 23.41 | 18.49 | 24.38 |
| Wake from light sleep | 33.78 | 44.79 | 33.29 | 42.94 |

**Read-only sharing and reclamation.** Two instances and 10 forks read every page of two 8 MiB files. Each mapping saved about 91.67% of its physical footprint (1 − ΣPSS / ΣRSS). A separate fixed-size sandbox loaded 64 MiB of clean file cache. Its measured cgroup usage fell by 52.7 MiB after injecting a 73% pressure reading.

**v1.9.0 single-host density.** Separate trials. Per-instance estimates use the median change in host available memory. Short trials do not establish sustained capacity.

| Workload and start (UTC) | vCPU / MiB | CPU / RAM cap | Batch | Ready / verified / planned | Hold (s) | MiB / instance | First output P95 (ms) | OOM kills | Result |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| Light Python · 12-28 10:52 | 0.25/128 | 3.13× / 2× | 4 | 100/100/100 | 3600 | 23.55 | 1018 | 0 | pass |
| Light Python · 12-28 12:45 | 0.25/128 | 3.13× / 2× | 4 | 100/100/100 | 3600 | 21.01 | 859 | 0 | pass |
| Idle Python · 12-28 11:31 | 0.25/128 | 8× / 1× | 2 | 200/200/200 | 3600 | 24.25 | 954 | 0 | pass |

Median host CPU PSI some (10 s averages) during the hour-long tests was Light Python · 12-28 10:52 53.6% / Light Python · 12-28 12:45 44.29% / Idle Python · 12-28 11:31 68.39%. The hosts experienced CPU contention. Capacity depends on the workload.

**Pressure migration across two cloud hosts.** Anonymous memory load in Worker cgroups, 10 transfers. P50 / P95 gaps between successful client responses were 4402 / 4903 ms. End-to-end transfers took 5332 / 5682 ms. Probes ran every 50 ms. Gaps include network and sampling overhead. Explicit SDK reconnects numbered 0.

Of 970 activity probes, 249 did not confirm a runnable session, including 6 request errors. External connections may need to reconnect.

[Method and previous results](docs/benchmarks.md) · [Timing samples](docs/benchmarks/measurements.json)
<!-- /benchmarks -->

**Control-plane concurrency.** In a separate earlier run, eight clients alternated between `/readyz` and `/v2/sandboxes` for 120 seconds. All 7,655 requests succeeded, with 16 ms P95 and 28 ms P99 latency. This [load test](docs/endurance.md) covers readiness and list requests only.

On a dedicated test host with a native installation, run `sudo ./opensandbox benchmark` to measure [pause latency, first execution after wake and throttling under contention](tests/benchmark.mjs). See the [memory reclamation test](docs/memory-reclaim.md) for resource checks.

## Use cases

- [Coding agent](examples/coding_agent.py) — Edit a module, inspect a failing test and verify the fix.
- [Browser automation](examples/browser_agent.py) — Interact with a private test page and save a screenshot.
- [Custom toolchains](examples/build_template.py) — Package project dependencies into a reusable template.

## Documentation

[Guides](https://opensandbox-labs.github.io/OpenSandbox/docs/) · [Deployment](docs/deployment/README.md) · [Operations](docs/operations/README.md) · [Troubleshooting](docs/troubleshooting/README.md) · [Implementation](docs/implementation/README.md)

## Contributing

Include a reproducible example with each [bug report](https://github.com/OpenSandbox-Labs/OpenSandbox/issues). For changes to the runtime, add a regression case in [tests/](tests/). Run `node tests/protocol.mjs` offline or `sudo ./opensandbox test` on a dedicated Ubuntu test host. The full suite starts services and exercises failure recovery.

## License

[MIT + NO CLAUDE (MITNC-1.0)](LICENSE) restricts use by Anthropic and other excluded parties. Third-party components retain their [original licenses](web/THIRD_PARTY.txt).
