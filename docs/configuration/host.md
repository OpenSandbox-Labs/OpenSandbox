# Host and deployment settings

[Configuration index](README.md) · [简体中文](host.zh-CN.md)

## Where to make changes

| Installation | Where to edit | How to apply |
| --- | --- | --- |
| [Compose release](../quickstart.md) | `/etc/opensandbox/opensandbox.env`, one `NAME=value` per line. Only root should have write access. | Reapply the installed release for port or image loading mode changes, as in the example below. For other worker settings, run `sudo systemctl restart opensandbox-compose-worker.service`. |
| [Compose from source](../compose.md) | In the repository root, exported variables override `.env`, which overrides [compose.yaml](../../compose.yaml) defaults. | Run `docker compose config -q && docker compose up -d --wait` there. Restart the Worker after port or storage changes. |
| Host Worker with Compose from source | Pass settings at startup. The Worker does not read the repository’s `.env`. | Stop with Ctrl+C and relaunch, for example with `sudo env OPENSANDBOX_IMAGE_IMPORT=0 bash install.sh compose-worker`. |
| [Native installation](../deployment/README.md) started manually | `.state/local` accepts only the ports, region and monitoring switch listed in the [launcher](../../opensandbox). File values override matching environment variables. | Run `sudo ./opensandbox stop` before editing, then `sudo ./opensandbox up` and `sudo ./opensandbox doctor`. |

The [installer](../../deploy/install-release.sh) manages `/opt/opensandbox/current/.env`. Containers receive only the variables passed by Compose. At startup, the [host Worker](../../deploy/compose/worker.sh) takes the API, Worker, PostgreSQL and Redis ports, artifact endpoint and bucket from the API container, overriding local values.

## Ports and health checks

The default bind address is `127.0.0.1`. Compose sets `OPENSANDBOX_TLS_PORT` to `0`. Connect clients to the API. Use an SSH tunnel or an authenticated HTTPS reverse proxy for remote access.

| Service | Compose variable | Default port | Check |
| --- | --- | ---: | --- |
| API and console | `OPENSANDBOX_PORT` | 18789 | `/controlz` checks PostgreSQL and Redis. `/readyz` also requires at least one online Worker. |
| Local Worker | `OPENSANDBOX_WORKER_PORT` | 18790 | Check `node` and `pool` in `/readyz` to confirm local registration. |
| PostgreSQL | `OPENSANDBOX_PG_PORT` | 15432 | API `/controlz` reports `postgres` as `up`. |
| Redis | `OPENSANDBOX_REDIS_PORT` | 16379 | API `/controlz` reports `redis` as `up`. |
| MinIO | `OPENSANDBOX_ARTIFACT_PORT` | 19000 | `/minio/health/ready` returns 200. |
| Grafana | `OPENSANDBOX_GRAFANA_PORT` | 13000 | `/api/health` reports `database` as `ok`. |
| Prometheus | `OPENSANDBOX_PROMETHEUS_PORT` | 19090 | `/targets` |
| Alertmanager | `OPENSANDBOX_ALERTMANAGER_PORT` | 19093 | Prometheus `/targets` reports `alertmanager` as `UP`. |
| Application exporter | `OPENSANDBOX_EXPORTER_PORT` | 19101 | `/metrics` |
| Node exporter | `OPENSANDBOX_NODE_EXPORTER_PORT` | 19100 | `/metrics` |

For source Compose, check the running API port with `docker compose exec -T api printenv OPENSANDBOX_PORT`. Query specific fields to avoid printing secrets.

## Change the Grafana port on a release installation

On a default single-host installation, check that port 13001 is free and drain active tasks. Run the commands below. In the editor, add or update `OPENSANDBOX_GRAFANA_PORT=13001` and save. Reapplying the release restarts the local Worker.

```bash
(
  set -eu
  release=$(sudo readlink /opt/opensandbox/current)
  sudoedit /etc/opensandbox/opensandbox.env
  sudo opensandbox-release install "${release##*/}"
  curl -fsS --retry 10 --retry-connrefused --retry-delay 2 http://127.0.0.1:13001/api/health
  curl -fsS http://127.0.0.1:18790/readyz
  curl -fsS http://127.0.0.1:18789/readyz
)
```

Check that `database` is `ok`, `node` identifies the local Worker and `workers` is at least 1. To revert, remove the line, repeat the steps and check port 13000.

## Storage and external dependencies

| Task | Settings and limits |
| --- | --- |
| Locate state | Compose mounts the `state` volume at `/state` in the API container. The Worker’s `OPENSANDBOX_STATE` defaults to `/var/lib/opensandbox/compose-worker` for releases and `.state/compose-worker` for source Compose. Back up these paths together with the [database, key volumes and artifact data](../compose.md). |
| Mount persistent volumes | With `OPENSANDBOX_JUICEFS_ROOT` unset, volumes stay on the node. To use [JuiceFS](../platform.md), migrate existing volumes first and specify the absolute path of an active mount on the Worker. |
| Change the artifact address | The standard Compose file builds `OPENSANDBOX_ARTIFACT_ENDPOINT` from `OPENSANDBOX_ARTIFACT_PORT`, defaulting to `http://127.0.0.1:19000`. It sets `OPENSANDBOX_ARTIFACT_BUCKET` to `opensandbox`. The environment file cannot override the endpoint or bucket directly. |
| Upload images from a browser | `OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT` defaults to the internal address. For remote browsers, set a reachable HTTPS origin and [configure MinIO CORS](../docker-images.md). This changes only the multipart upload URLs. |
| Connect to external PostgreSQL and Redis | In custom deployments, each process checks `OPENSANDBOX_DATABASE_URL` and `OPENSANDBOX_REDIS_URL` first, then `database-url` and `redis-url` under `OPENSANDBOX_CONFIG_DIR` or the state directory if unset. Missing files fall back to local ports. [Stateless APIs](../ha.md) require explicit URLs. Standard Compose does not pass through these URL variables. |

## Admin access, API keys and email

| Task | Steps and checks |
| --- | --- |
| Sign in to Operations | In a private terminal, run `sudo opensandbox-release admin` for a release or `docker compose exec api opensandbox admin` for source Compose. Open the one-time link to complete setup. |
| Access a workspace | Create a workspace key under **API Keys**. Use `E2B_API_KEY` in the client or the `X-API-Key` HTTP header and run the [quickstart](../quickstart.md). Reserve the administrator token for Operations. |
| Enable email sign-in | No sender is configured by default. As a platform administrator, go to **Operations → Email service → Configure sender email**. Enter the Gmail address and 16-character Google app password. Allow TLS connections from the API to `smtp.gmail.com:465`. **Verify and save** applies the change immediately. Select **Send test email** and check the sender’s inbox. |

## Common Worker settings

| Variable | Default | Effect |
| --- | --- | --- |
| `OPENSANDBOX_DISTRIBUTION_MODE` | `lazy` on one or more hosts | [On-demand reads](../lazy.md) require NBD and dm-clone. Set `local` to fetch complete packs before mounting. Offline enrollment without an origin uses `local`. |
| `OPENSANDBOX_DISTRIBUTION_DIR` | `$OPENSANDBOX_STATE/distribution` from source, `/var/lib/opensandbox/distribution` for packages | Use an absolute, worker-owned directory. [Reserve space](../distribution.md#host-and-disk-checks) for the full packs in either mode. |
| `OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY` | `/etc/opensandbox/distribution.pub` | Enrolled workers use `/opt/opensandbox-worker/.state/distribution.pub` and `OPENSANDBOX_REMOTE_WORKER=1` for verification only. |
| `OPENSANDBOX_DISTRIBUTION_SIGNING_KEY` | `/etc/opensandbox/distribution.key` | [Publisher only](../distribution.md#one-host). Keep the Ed25519 private key at an absolute path with mode `0600`. |
| `OPENSANDBOX_REGISTRIES` | `docker.io,ghcr.io` | Set the same comma-separated list of hosts on the API and Workers. [Image import policy](../docker-images.md) checks workspace overrides first, then global settings, then this default. Verify with `GET /template-imports`. |
| `OPENSANDBOX_IMAGE_IMPORT` | On for publishers | Set to `0` to stop this Worker from picking up image import jobs. |
| `OPENSANDBOX_TRANSPARENT`, `OPENSANDBOX_UPLINK` | Off, unset | Set to `1` and the outbound interface name to enable [transparent IPv4 networking](../networking.md). Sandboxes using it cannot restore memory. |
| `OPENSANDBOX_RECOVERY_KEY_FILE` | Unset | Give each Worker in a recovery pool an absolute path to a private file with the same key. Requires [shared artifact storage](../platform.md). |
| `OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS` | Off | Set to at least 30 seconds. Only portable sessions with a shared recovery key qualify. Busy sessions defer capture. |
| `OPENSANDBOX_ARCHIVE_AFTER_SECONDS` | Off | A positive value sets the minimum pause duration before the Worker verifies the remote checkpoint and clears its local cache. |
| `OPENSANDBOX_INCREMENTAL` | Off | Set to `1` for [incremental uploads](../incremental.md) of new v4 checkpoints. Upgrade all restore nodes first. |
| `OPENSANDBOX_LAZY_RESTORE` | On | Set to `0` to disable background paging. Only checkpoints with separate page files support background restore. |
