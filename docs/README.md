# OpenSandbox documentation

[Project home](../README.md) · [简体中文](README.zh-CN.md)

## Run your first sandbox

- **I have a gateway URL and an API key.** [Create a sandbox, run a command and clean up with an SDK](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/sdk.html)
- **I can sign in to the console.** [Find the gateway URL and create an API key](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/prepare.html)
- **I need a server.** [Install on Linux with Docker Compose](quickstart.md)

## Common tasks

| Goal | Instructions |
| --- | --- |
| Run code | [Shell commands](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/run.html) · [Python](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/run-code.html) · [Git](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/git.html) |
| Use my own environment | [Import a Docker image](docker-images.md) · [Build from a Dockerfile](templates.md) |
| Keep files after release | [Local and shared volumes](volumes.md) · main, unreleased |
| Save progress | [Pause a sandbox](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/pause.html) · [Take a snapshot](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/snapshot.html) · [Mount a volume](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/mount.html) |
| Connect to the network | [Preview a service](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/preview.html) · [Restrict outbound traffic](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/update-network.html) · [Inject credentials](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/headers.html) |

[All user guides](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/) · [API and SDK reference](reference/README.md) · [Example projects](../examples/README.md)

## Change a setting

[Find a setting](configuration/README.md) by task or parameter name.

- [One sandbox](configuration/sandbox.md) — timeouts, CPU, memory and idle behavior
- [Console](configuration/console.md) — permissions, quotas, alerts and worker pools
- [Host and deployment](configuration/host.md) — configuration files, ports, object storage and workers

## Operations and architecture

[Troubleshooting](troubleshooting/README.md) · [Deployment](deployment/README.md) · [Operations](operations/README.md) · [Image distribution](distribution.md)

[Architecture](architecture/README.md) · [Implementation](implementation/README.md) · [Benchmarks](benchmarks.md)
