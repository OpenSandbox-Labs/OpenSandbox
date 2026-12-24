# Deploy the control plane

Use a dedicated x86-64 Linux host with Docker Engine, Compose v2.40 or later and at least 8 GiB RAM. Run commands from the checkout matching your release. The services use Linux host networking and listen on loopback. PostgreSQL and Redis publish only to loopback. Do not run the native installer alongside this stack on the default ports.

## Build from source

Before the first image release, or when testing a change, run the following in a fresh checkout. If you already have a `.env`, edit the image setting there instead.

```bash
docker build -t opensandbox:local .
printf 'OPENSANDBOX_IMAGE=opensandbox:local\n' >> .env
docker compose up -d --wait
docker compose ps
bash tests/compose.sh
```

The verification script requires Bash, curl and jq. With a published release, replace the local tag in `.env` with `opensandboxlabs/opensandbox:<release-tag>`, then run `docker compose pull` and `docker compose up -d --wait`. The one-shot configuration container exits successfully after provisioning the volumes.

## Connect

Run `docker compose exec api opensandbox link` for a one-time user URL or `docker compose exec api opensandbox admin` for an administrator URL. Keep these links private. Forward ports from a laptop with `ssh -N -L 18789:127.0.0.1:18789 -L 13000:127.0.0.1:13000 user@host`. Use an authenticated TLS reverse proxy for external access.

| Service | Loopback port | Check |
| --- | ---: | --- |
| API and consoles | 18789 | `/controlz` checks PostgreSQL and Redis. `/readyz` also requires a live worker. |
| Grafana | 13000 | Sign in as `opensandbox-admin`. Read the initial password privately with `docker compose exec grafana cat /config/grafana.key`. |
| Prometheus | 19090 | Open `/targets` to check four scrape targets. |
| Alertmanager | 19093 | Routes firing and resolved events to the API using a generated bearer token. |
| Application and node exporters | 19101, 19100 | `/metrics` |
| PostgreSQL, Redis | 15432, 16379 | `docker compose ps` |

## Run sandboxes

On the same Ubuntu 24.04 host, start a foreground worker in another terminal. The installer downloads dependencies, builds the local runtime and starts gVisor. The worker needs root for cgroup v2 and filesystem management. Keep the terminal open. Stop it with Ctrl+C before stopping the control plane. Re-run the command after a host restart or version upgrade.

```bash
sudo bash install.sh compose-worker
```

Wait for `curl -fsS http://127.0.0.1:18789/readyz` to report a worker, then follow the [SDK quickstart](quickstart.md#run-the-sdk-example). This mode supports a local worker. Use the native deployment for SSH worker enrollment. Never expose the Docker socket to the API.

## Data and tuning

- PostgreSQL has a 2 GiB container limit, 256 MiB shared buffers, 100 connections, 4 MiB per sort or hash operation and 64 MiB maintenance memory. The 768 MiB effective cache size is a planner estimate. Budget memory across concurrent queries before raising connection or work memory limits. WAL compression and spread checkpoints reduce write bursts.
- Redis caps data at 256 MiB inside a 512 MiB container. AOF uses one-second fsync. The no-eviction policy protects live keys and rejects new writes at capacity. Monitor memory and rejected commands before increasing the limit.
- Prometheus retains up to 15 days or 5 GB of blocks. Allow extra space for WAL and active data. Grafana loads runtime, capacity and tenant dashboards on startup.
- Keep named volumes, including generated secrets, together with the host worker's `.state/compose-worker`. Back up PostgreSQL and worker data before upgrades. `docker compose down` preserves volumes. Adding `-v` destroys them. Stop writes before changing versions and use the same release for worker and control plane.

## Release automation

The [CI workflow](../.github/workflows/ci.yml) runs on pull requests, main pushes, manual dispatch and published releases. It builds the console, checks protocol coverage, runs Rust tests and recreates the Compose stack. Host-only gVisor tests remain in the native suite.

Maintainers set the repository Actions secrets `DOCKERHUB_USERNAME` and `DOCKERHUB_TOKEN` using a Docker ID with write access to `opensandboxlabs/opensandbox` and a read/write access token. Publish a GitHub Release with a Docker-compatible tag such as `v2.0.0`. The release job pushes the tested Linux amd64 artifact under the release tag, adds `2.0.0` for that version, and updates `latest` only for non-prereleases. Pull requests never run the publish job.
