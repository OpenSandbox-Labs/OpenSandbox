# Deploy the control plane

[Home](../README.md) · [Documentation](README.md) · [简体中文](compose.zh-CN.md)

For a first install, use the [Docker Compose release](quickstart.md). It starts the worker for you. If your team already runs OpenSandbox, [run the SDK example](quickstart.md#run-the-sdk-example) with your gateway URL and workspace API key.

The steps below build the API from source and run a foreground gVisor worker. Use a separate host to avoid sharing ports or volumes with a release or native install.

**Main branch, unreleased.** Compose initializes JuiceFS with PostgreSQL metadata and a dedicated MinIO bucket. The host worker needs XFS project quotas and a JuiceFS mount. [Check storage before creating a sandbox](volumes.md).

## Build from source

**Server terminal A.** Use Ubuntu 24.04 x86-64 with systemd, cgroup v2 and at least 8 GiB RAM. Have sudo, internet access, Docker Engine, Compose v2.40+, Bash, curl and jq available. Start in the root of a fresh checkout. Remove any old `OPENSANDBOX_IMAGE` override.

```bash
export OPENSANDBOX_IMAGE=opensandbox:local
docker compose up -d --build --wait
docker compose ps
bash tests/compose.sh
```

`Compose checks passed` means the control plane, storage and monitoring passed their checks. `workers` can still be 0. If a service fails, use `docker compose ps -a` and `docker compose logs --tail 80 api pg redis minio`. Both `init-config` and `init-artifacts` exit on success.

## Connect

**Laptop terminal.** Replace `user@host` with your SSH destination and keep the tunnel open. Skip this step if the browser and SDK run on the server.

```bash
ssh -N -L 18789:127.0.0.1:18789 -L 13000:127.0.0.1:13000 user@host
```

**Server terminal A.** Generate a single-use administrator link.

```bash
docker compose exec api opensandbox admin
```

Open the full URL, including `#login=`, in your laptop browser within 60 seconds. Enter the owner’s email and workspace name. Save the workspace API key and administrator token before leaving. They appear only once. The SDK uses the workspace key and `http://127.0.0.1:18789`.

Services listen on loopback by default. Use an authenticated TLS reverse proxy for external access. Keep sign-in links private. `docker compose exec api opensandbox link` opens the demo workspace only.

<details>
<summary>Ports and monitoring</summary>

| Service | Default port | Check |
| --- | ---: | --- |
| API and consoles | 18789 | `/controlz` checks PostgreSQL and Redis. `/readyz` also requires a live worker. |
| Host worker | 18790 | `/readyz` returns the node and pool. |
| Grafana | 13000 | Sign in as `opensandbox-admin`. Read the initial password privately with `docker compose exec grafana cat /config/grafana.key`. |
| Prometheus | 19090 | Expect four healthy targets at `/targets`. |
| Alertmanager | 19093 | Sends firing and resolved events to the API with a generated bearer token. |
| Application and node exporters | 19101, 19100 | `/metrics` |
| MinIO S3 | 19000 | `/minio/health/ready` returns 200. Anonymous bucket listing returns 403. |
| PostgreSQL, Redis | 15432, 16379 | `docker compose ps` |

</details>

## Run sandboxes

**Server terminal B.** Run this in the same checkout on the same host. Leave it running. The worker needs root for cgroups and mounts. Never mount the Docker socket into the API container.

```bash
sudo bash install.sh compose-worker
```

The source installer prepares the [signing publisher](distribution.md#one-host) and enables on-demand reads from MinIO by default. Peer transfers are optional on multiple hosts. Protect the signing key separately from the worker state.

**Back in terminal A**, wait for the worker to build and register.

```bash
curl -fsS http://127.0.0.1:18789/readyz
```

When `workers` is at least 1, [run the SDK example](quickstart.md#run-the-sdk-example) on your laptop. Expect `count=3`. If `/controlz` passes but `/readyz` fails, [check startup logs](troubleshooting/README.md) in terminal B.

To stop, press Ctrl+C in terminal B before running `docker compose down` in terminal A. **Adding `-v` destroys the volumes.** Restart the foreground worker after host restarts and upgrades.

## Artifact storage

Compose runs one MinIO server with a private `opensandbox` bucket using a digest-pinned [pgsty build](https://hub.docker.com/r/pgsty/minio). Data survives container replacement. There is no replica for host failover.

- **Change the port** in `.env` with `OPENSANDBOX_ARTIFACT_PORT` before starting a source build. The worker copies `OPENSANDBOX_ARTIFACT_ENDPOINT` (default `http://127.0.0.1:19000`), `OPENSANDBOX_ARTIFACT_BUCKET` and credentials from the API at startup. Restart it after changes.
- **Protect credentials.** The `artifact-access` and `artifact-secret` pair can list the bucket, read its location and read, write or delete objects. Never pass it to a sandbox. The root password stays in the separate `artifact-config` volume.

### Storage layout and recovery

| Object prefix | Contents |
| --- | --- |
| `checkpoints/<session>/<generation>/` | Work disk, optional memory and manifest uploaded during a deep pause |
| `snapshots/<id>/` | Named snapshots for new sandboxes. Existing local snapshots are not uploaded automatically. |
| `blocks/v1/` | Sealed chunks for [incremental checkpoints and snapshots](incremental.md) |
| `distribution/v2/<scope>/` | Manifests, ComposeFS metadata, EROFS packs and verification trees for [signed image distribution](distribution.md) |

A light pause keeps the process on the worker. Deep pause commits after upload. On a cache miss, the worker verifies object digests. Restoring memory requires compatible gVisor, the original keyring and accessible storage. Native installs default to local storage.

The publisher converts [Docker or OCI inputs](docker-images.md) to signed images. Signed distribution shares read-only content within a workspace or an operator-approved public scope. Work disks and mounted volumes stay independent. Checkpoint cleanup leaves image objects untouched.

<details>
<summary>Test remote recovery on a disposable deployment</summary>

Before starting Compose and the worker, set a non-default API port and a unique `COMPOSE_PROJECT_NAME` beginning with `osci`. Run `npm ci --prefix tests --ignore-scripts`, then `node tests/compose-artifacts.mjs` as the worker owner. The test removes its own local cache entries to verify recovery from the bucket.

</details>

## Data and tuning

Before upgrading, drain workloads and stop writes. Back up PostgreSQL, named volumes (including `state`, `artifact-data` and `artifact-config`), worker state and the keyring together. Keep the control plane and worker on the same version. [Migrate older images](distribution.md#upgrade-an-existing-pool) and test restore before removing old sources.

| Deployment | Working directory | [Configuration](reference/README.md) | Worker state |
| --- | --- | --- | --- |
| Release | `/opt/opensandbox/current` | `/etc/opensandbox/opensandbox.env` | `/var/lib/opensandbox/compose-worker` |
| Source | Checkout root | `.env` | `.state/compose-worker` |

<details>
<summary>Database and monitoring defaults</summary>

- PostgreSQL has a 2 GiB limit, 100 connections, 256 MiB shared buffers, 4 MiB per sort or hash operation and 64 MiB maintenance memory. The 768 MiB effective cache size is a planner estimate. Budget for concurrent queries before increasing limits.
- Redis caps data at 256 MiB in a 512 MiB container. AOF syncs every second. At capacity Redis rejects new writes and preserves existing keys.
- Prometheus retains up to 15 days or 5 GB of blocks. Allow extra space for WAL and active data. Grafana includes runtime, capacity and tenant dashboards.

</details>

### Native workers

For SSH enrollment, use the same endpoint and bucket on the control plane and source worker. Store matching bucket credentials in their private state directories. Start the source worker first to publish built-in images. Use HTTPS or an HTTP endpoint on `127.0.0.1` with an explicit port. SSH forwards the latter to worker loopback port 39000.

The enrollment archive carries service credentials and the verification public key. Keep the signing key on the publisher. With object storage, remote workers default to `lazy` and fetch missing blocks on demand. Without it, the archive includes complete signed built-in images for `local` mode. Restrict access to the installation directory.

## Release automation

[CI](../.github/workflows/ci.yml) checks docs, protocol coverage, Rust tests and Compose services. Pull requests and releases also install the worker and run agent examples. Run [multi-host image tests](../tests/distribution/README.md) separately.

Maintainers set `DOCKERHUB_USERNAME` and `DOCKERHUB_TOKEN` in Actions using a Docker ID with write access to `opensandboxlabs/opensandbox` and a read/write token. Publishing a GitHub Release such as `v2.0.0` pushes the tested Linux amd64 image with tags `v2.0.0` and `2.0.0`. Only stable releases update `latest`. Pull requests never publish.
