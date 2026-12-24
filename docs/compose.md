# Deploy the control plane

[Home](../README.md) · [Documentation](README.md) · [简体中文](compose.zh-CN.md)

Use a dedicated x86-64 Linux host with Docker Engine, Compose v2.40 or later and at least 8 GiB RAM. Run commands from the checkout matching your release. The services use Linux host networking and listen on loopback. PostgreSQL, Redis and MinIO publish only to loopback. Do not run the native installer alongside this stack on the default ports.

## Build from source

Run from a fresh checkout. Remove any legacy `OPENSANDBOX_IMAGE` override first.

```bash
docker compose up -d --build --wait
docker compose ps
bash tests/compose.sh
```

The verification script requires Bash, curl and jq. Use the [v0.1 checkout](https://github.com/OpenSandbox-Labs/OpenSandbox/tree/v0.1) for the original Docker Hub preview. That image predates object storage. For a newer matching release, pull the image explicitly, set `OPENSANDBOX_IMAGE` to its full name and run `docker compose up -d --no-build --wait`. The one-shot services init-config and init-artifacts exit after provisioning volumes and the private bucket.

## Connect

Run `docker compose exec api opensandbox link` for a one-time user URL or `docker compose exec api opensandbox admin` for an administrator URL. Keep these links private. Forward ports from a laptop with `ssh -N -L 18789:127.0.0.1:18789 -L 13000:127.0.0.1:13000 user@host`. Use an authenticated TLS reverse proxy for external access.

| Service | Loopback port | Check |
| --- | ---: | --- |
| API and consoles | 18789 | `/controlz` checks PostgreSQL and Redis. `/readyz` also requires a live worker. |
| Grafana | 13000 | Sign in as `opensandbox-admin`. Read the initial password privately with `docker compose exec grafana cat /config/grafana.key`. |
| Prometheus | 19090 | Open `/targets` to check four scrape targets. |
| Alertmanager | 19093 | Routes firing and resolved events to the API using a generated bearer token. |
| Application and node exporters | 19101, 19100 | `/metrics` |
| MinIO S3 | 19000 | `/minio/health/ready` returns 200. Anonymous bucket listing returns 403. |
| PostgreSQL, Redis | 15432, 16379 | `docker compose ps` |

## Run sandboxes

On the same Ubuntu 24.04 host, start a foreground worker in another terminal. The installer downloads dependencies, builds the local runtime and starts gVisor. The worker needs root for cgroup v2 and filesystem management. Keep the terminal open. Stop it with Ctrl+C before stopping the control plane. Re-run the command after a host restart or version upgrade.

```bash
sudo bash install.sh compose-worker
```

Wait for `curl -fsS http://127.0.0.1:18789/readyz` to report a worker, then follow the [SDK quickstart](quickstart.md#run-the-sdk-example). This mode supports a local worker. Use the native deployment for SSH worker enrollment. Never expose the Docker socket to the API.

## Artifact storage

Compose uses a digest-pinned [pgsty community build](https://hub.docker.com/r/pgsty/minio) for both MinIO and mc. It starts a single MinIO server with a private `opensandbox` bucket. Set `OPENSANDBOX_ARTIFACT_PORT` in `.env` before startup to change its loopback port. The API and host worker share `OPENSANDBOX_ARTIFACT_ENDPOINT` (default `http://127.0.0.1:19000`) and `OPENSANDBOX_ARTIFACT_BUCKET`. The worker launcher copies these settings and the generated `artifact-access` and `artifact-secret` files from the API. Restart it after changing settings.

The application identity can list the bucket, read its location and read, write or delete its objects. Keep it out of sandboxes. The root password stays in the separate `artifact-config` volume. Back up that volume, `artifact-data`, `state` and PostgreSQL together with writes stopped. This single-host deployment provides persistence across container replacement but no replication or host failover.

### Storage layout and recovery

The worker uses [umoci](https://github.com/opencontainers/umoci) to build an OCI image layout, unpack the root filesystem and create a separate manifest per template revision. [gVisor](https://gvisor.dev/docs/user_guide/quick_start/oci/) runs the resulting OCI runtime bundle. Boot commands, mount permissions and credentials remain runtime settings. Importing arbitrary Docker images is outside this workflow.

| Object prefix | Contents |
| --- | --- |
| `oci/blobs/sha256/` | Shared layers, configs and manifests addressed by digest |
| `oci/<workspace-hash>/` | Authorized application layer archives |
| `checkpoints/<session>/<generation>/` | Encrypted workspace, optional memory and manifest for a deep pause |
| `snapshots/<id>/` | Named snapshots for cloning |

A light pause keeps the process on the worker. Deep pause uploads sealed files before committing the paused state. On a cache miss the worker verifies the selected objects against stored digests. Memory restore still needs compatible gVisor, worker keys and storage. Keep the original keyring. Remote key migration and automatic collection of unreferenced image blobs are not included. Existing local snapshots are not retroactively uploaded. The native installer retains local storage by default.

For a disposable test deployment set a non-default API port and a unique `COMPOSE_PROJECT_NAME` beginning with `osci` before starting Compose and the worker. Install SDK dependencies with `npm ci --prefix tests --ignore-scripts` and run `node tests/compose-artifacts.mjs` as the worker owner. The test removes its own local cache entries to verify remote recovery.

## Data and tuning

- PostgreSQL has a 2 GiB container limit, 256 MiB shared buffers, 100 connections, 4 MiB per sort or hash operation and 64 MiB maintenance memory. The 768 MiB effective cache size is a planner estimate. Budget memory across concurrent queries before raising connection or work memory limits. WAL compression and spread checkpoints reduce write bursts.
- Redis caps data at 256 MiB inside a 512 MiB container. AOF uses one-second fsync. The no-eviction policy protects live keys and rejects new writes at capacity. Monitor memory and rejected commands before increasing the limit.
- Prometheus retains up to 15 days or 5 GB of blocks. Allow extra space for WAL and active data. Grafana loads runtime, capacity and tenant dashboards on startup.
- Keep named volumes, including generated secrets, together with the host worker's `.state/compose-worker`. Back up PostgreSQL and worker data before upgrades. `docker compose down` preserves volumes. Adding `-v` destroys them. Stop writes before changing versions and use the same release for worker and control plane.

## Release automation

The [CI workflow](../.github/workflows/ci.yml) runs on pull requests, main pushes, manual dispatch and published releases. It builds the console, checks protocol coverage, runs Rust tests and recreates the Compose stack. Host-only gVisor tests remain in the native suite.

Maintainers set the repository Actions secrets `DOCKERHUB_USERNAME` and `DOCKERHUB_TOKEN` using a Docker ID with write access to `opensandboxlabs/opensandbox` and a read/write access token. Publish a GitHub Release with a Docker-compatible tag such as `v0.1`. The release job pushes the tested Linux amd64 artifact under the release tag, adds `0.1` for that version, and updates `latest` only for non-prereleases. Pull requests never run the publish job.

### Native workers

For native SSH enrollment, set the same artifact endpoint and bucket on the control plane and source worker. Provision the two bucket credentials in their private state directories and start the source worker first to publish the built-in images. Use a reachable HTTPS endpoint or a local HTTP endpoint on 127.0.0.1 with an explicit port. The latter uses SSH reverse forwarding to worker loopback port 39000. With artifact storage enabled, the enrollment archive contains image digests and scoped credentials and omits the image layers. Keep the worker installation directory private.
