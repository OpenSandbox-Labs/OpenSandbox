# OpenSandbox technical documentation

[Project home](../README.md) · [简体中文](README.zh-CN.md)

[Set up on-demand image distribution](distribution.md) · [How workers share and verify files](implementation/distribution.md)

OpenSandbox gives agents isolated execution environments on your own Linux hosts. Each sandbox has its own processes and working directory. Create it with a workspace API key and reconnect by sandbox ID across requests.

[Startup and fork benchmarks](benchmarks.md)

## Start here

1. [Install OpenSandbox](quickstart.md)
2. [Create a sandbox with E2B](guides/e2b.md)
3. [Run an agent example](../examples/README.md)
4. [Configure autoscaling](guides/serverless.md)
5. [Explore the API](reference/README.md)
6. [Understand the architecture](architecture/README.md)

## Choose a guide

| Task | Start here | What to verify |
| --- | --- | --- |
| Deploy a new installation | [Deployment](deployment/README.md) | Confirm both health endpoints, then create a sandbox and read a file with the E2B SDK. |
| Operate a live installation | [Operations](operations/README.md) | Check capacity and alert delivery, drain a worker and rehearse recovery before upgrading. |
| Handle an incident | [Troubleshooting](troubleshooting/README.md) | Locate the failing layer, preserve evidence and retry the affected operation safely. |
| Understand the code | [Implementation](implementation/README.md) | Follow a request from authentication to placement, guest execution and recovery. |

Start with the [Docker Compose quickstart](quickstart.md). See [Compose configuration](compose.md) for ports, storage and monitoring.

## Find a specific topic

| Question | Guides |
| --- | --- |
| How do I run a command or connect an editor? | [SDK examples](../sdk/README.md) · [Rust client](sdk.md) · [VS Code](vscode.md) · [Protocol coverage](../protocol-support.json) |
| How do I prepare and distribute a template? | [Import Docker images](docker-images.md) · [Build from a Dockerfile](templates.md) · [Build and verification](template-builds.md) · [How workers load images](lazy.md) · [Signed image distribution](distribution.md) |
| Where do sandbox writes go? | [Work disks and pause](implementation/runtime.md) · [Mount a persistent volume](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/volumes.html) · [Take a snapshot](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/snapshot.html) |
| Where does a sandbox run? | [Fleet management and worker identity](platform.md) · [Scheduling and overcommit](scheduling.md) · [Memory pressure and stateful migration](pressure-management.md) |
| What happens between agent calls? | [Session runtime and pause modes](implementation/runtime.md) · [Memory reclamation](memory-reclaim.md) |
| Where are credentials injected? | [Network modes, egress and credentials](networking.md) |
| How do I investigate a running sandbox? | [Live diagnostics](diagnostics.md) · [Incident checks](troubleshooting/README.md) |
| What survives a failure? | [Incremental checkpoints and garbage collection](incremental.md) · [API replicas and database failover](ha.md) |
| How do I verify a release? | [Acceptance checklist](../tests/release/README.md) |
| How do I test concurrent requests? | [Workload and thresholds](endurance.md) |

## Reproduce a result

Use the documentation from the same Git revision as the deployment. Shell examples start in the repository root unless stated otherwise. Use the signed-in console's **User guide** for task-specific examples. Keep login links, API keys and raw logs out of issue reports.
