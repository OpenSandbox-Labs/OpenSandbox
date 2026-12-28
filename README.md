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

- **First command.** [Create and execute in one request](docs/diagnostics.md) with a bounded command and inspect its exit status.
- **Startup and distribution.** Refill warm pools from recent demand and inspect [startup stages](docs/diagnostics.md). Configure [on-demand EROFS reads and peer caches](docs/lazy.md) for cold workers.
- **Parallel branches.** Use E2B `fork()` to branch from the same execution point, handle per-branch failures and trace ancestry. [Benchmark startup and cloning](docs/benchmarks.md).
- **Shared template data.** Map read-only assets across local sandboxes and Fork branches. Use a private window for edits. [Python example and memory measurements](docs/benchmarks.md#sharing-template-memory-on-one-worker).
- **Reproducible environments.** Build [OCI templates](docs/template-builds.md) from Dockerfiles or [import Docker images](docs/docker-images.md). Imports are enabled by default. Subject to workspace policy, workspace owners and clients with unrestricted workspace keys can import compatible images. OpenSandbox pins each tag to a digest, runs your initialization command and checks readiness before publishing the template.
- **Elastic sessions.** Workers adjust CPU and memory within configured limits. Freeze processes for short waits or save an encrypted checkpoint of memory and workspace files for longer pauses.
- **Controlled network access.** The [egress proxy](docs/networking.md) injects credentials into matching HTTP(S) requests so agent code can call an API without reading its key.
- **SDKs and operations.** Use supported [E2B operations](docs/guides/e2b.md) or [native SDKs](sdk/README.md) for Python, TypeScript, Go and Rust. Manage workspace quotas in the console and track capacity in Grafana.

### Install a native SDK

[Choose one command to install from a public registry without a checkout.](sdk/README.md)

```bash
python -m pip install opensandbox-labs
npm install @opensandbox-labs/sdk
go get github.com/OpenSandbox-Labs/OpenSandbox/sdk/go@latest
cargo add opensandbox-sdk
```

The [native Git API (v1.3.0)](sdk/README.md) runs Git inside the sandbox. The E2B example below installs the official E2B SDK separately.

## Install in one command

Use a dedicated Ubuntu 24.04 x86-64 server with systemd, cgroup v2, 4 CPU cores, 8 GiB RAM and 40 GiB free disk. The installer starts Docker Compose services and a host gVisor worker.

```bash
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v1.8.0/deploy/install-release.sh | sudo bash -s -- install v1.8.0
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

[Technical documentation](https://opensandbox-labs.github.io/OpenSandbox/docs/architecture/) · [User guide](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/prepare.html)

<img src="docs/diagrams/overview.svg" alt="OpenSandbox runtime architecture" width="900">

The Rust control plane schedules sessions across workers. Each worker runs gVisor sandboxes with a read-only root and a private workspace. The default work disk uses tmpfs, so export important files before deleting a sandbox. Recovery on another eligible worker in the same pool requires shared checkpoints and recovery keys.

## Startup benchmarks

![Median time to verified command output](site/benchmark.svg)

The v1.8 results use the published Worker and its matching image. Each version ran 100 serial trials per path at different times on the same shared Linux host with eight logical CPUs. Times are in milliseconds. Except for creation alone and both pause modes, the clock stops after verifying the first command's output. Native `firstCommand` takes one request, E2B takes two. Pool preparation and image transfer are excluded.

| Operation | v1.7 P50 | v1.8 P50 | v1.8 P95 |
| --- | ---: | ---: | ---: |
| Warm create, API return | 43.94 | 11.87 | 21.05 |
| Warm + native first command | 94.93 | 28.82 | 55.96 |
| Warm + E2B first command | 141.90 | 42.94 | 63.61 |
| Cold start, cached image | 388.98 | 167.59 | 231.29 |
| Live Fork, one child | 707.96 | 260.65 | 343.20 |
| Full pause | 126.43 | 56.16 | 82.05 |
| Full restore | 363.94 | 209.99 | 275.25 |
| Light sleep | 21.23 | 8.27 | 19.51 |
| Wake from light sleep | 97.12 | 32.74 | 60.14 |

The first package run met 7/8 P50 goals. Full restore took 209.99 ms against a goal below 200 ms. The [interleaved and clean-install runs](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/comparison-v1.8.0.json) met 6/8 and 8/8 goals, with restore times of 233.25 and 192.73 ms respectively.

This release used the runtime performance criteria. The full checklist has 1,267 verified items out of 1,325. The [58 outstanding checks](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/unverified-v1.8.0.md) include 72-hour availability and physical host failover.

[Method, P99 and targets](docs/benchmarks.md) · [Package samples](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/installed-v1.8.0.json) · [Source build samples](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.8.0/runtime-v1.8.0.json) · [v1.7 samples](https://github.com/OpenSandbox-Labs/OpenSandbox/releases/download/v1.7.0/runtime-v1.7.0.json)

[Density and state costs](docs/benchmarks.md) cover four workloads, light sleep, full checkpoints and a ten-way fork. The largest tested Python group held 24 sessions for 60 seconds. The next tier exceeded the configured memory budget.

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
