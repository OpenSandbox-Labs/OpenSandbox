# Turn a Docker image into a sandbox template

[Documentation](README.md) · [简体中文](docker-images.zh-CN.md)

Use this workflow in v1.5 or later when you already have a Linux image. If you have source files instead, see [Build from a Dockerfile](templates.md). The import creates a workspace template. It runs the image under gVisor with UID 1000 and a read-only root filesystem. Choose an image that can start without privileged access, a Docker socket or host devices.

## Enable imports on a worker

On a dedicated [Compose installation](quickstart.md), check that the host worker has `skopeo`, `umoci`, `patchelf`, `bubblewrap` and `curl`. Use `sudo systemctl edit opensandbox-compose-worker.service` to add this drop-in. Choose only the registry hosts your tenants may access.

```ini
[Service]
Environment=OPENSANDBOX_IMAGE_IMPORT=1
Environment=OPENSANDBOX_REGISTRIES=docker.io,ghcr.io
```

Restart the worker during a maintenance window. For Harbor or Alibaba Cloud ACR, add the exact registry host to the comma-separated list. Use a host and optional port without the scheme or repository path. Ensure that the worker trusts the registry certificate and can reach its authentication and blob endpoints.

After the next heartbeat, check `GET /template-imports` with an unrestricted workspace key. Expect `enabled: true` and your host in `registries`. An empty list means the workspace has no eligible import worker advertising a registry. Check node pool access, worker health and environment settings.

Imports perform static image checks. To require vulnerability scanning and signature verification, provision Syft, Grype, cosign and signing keys as in [Build and verification](template-builds.md) and set `OPENSANDBOX_ATTEST=1` on the worker. Reject images containing credentials, including secrets in old layers.

For private CAs, install the public CA certificate on the worker at `/etc/containers/certs.d/<host:port>/ca.crt`. Use uncompressed or gzip OCI layers with at most 4 GiB of expanded tar data across all layers. Manual retries and update checks count toward the daily import limit.

## Create a template

As workspace owner, open **Sandbox templates → Docker images → Import image**. Select **Registry**, name the template `my-python` and enter `python:3.12-slim`. For private images, add a pull-only identity under **Registry credentials → Add credential** and select the credential for that host. Select **Create template** and wait for `ready`.

For automation, choose **one** of these equivalent clients. Set `OPENSANDBOX_URL` to the API origin and supply `E2B_API_KEY` through a secret manager. Use a unique template name per run.

```bash
opensandboxctl import-image my-python python:3.12-slim --options '{"memoryMB":512}' --wait
```

```python
from opensandbox import Client

client = Client()
job = client.import_image("my-python", "python:3.12-slim", memoryMB=512)
ready = client.wait_import(job["id"])
with client.create(ready["templateID"]) as box:
    print(box.run(["/usr/local/bin/python", "-V"])["stdout"].decode())
```

The [Python SDK](../sdk/python/README.md) example starts an instance, checks the image's Python version and cleans up the instance. The template remains available. The job ID tracks the import. Use the returned `templateID` for sandbox creation.

## Upload a local image

Choose **Local archive** instead of Registry. Export one Linux image for the worker architecture using `docker save`. The upload accepts up to 256 MiB. Use a registry for larger images. Do not include remote credentials or enable automatic updates for an archive.

```bash
docker save -o image.tar my-app:1.0
opensandboxctl import-image my-app --archive image.tar --wait
```

The HTTP equivalent sends the raw tar body to `POST /template-imports/upload?name=my-app` with `Content-Type: application/octet-stream`. Keep sensitive data out of query parameters. A successful import releases the uploaded archive. Failed uploads retained for retry expire after 24 hours.

## Manage imports through the API

Use `X-API-Key` and HTTPS outside loopback. These OpenSandbox extensions require an unrestricted workspace key. Private registry operations also require `allowSecrets`. Console sessions use the same paths prefixed with `/console`. To retry a job, check for updates or stop automatic checks, use the key that submitted the job or sign in as workspace owner.

| Request | Purpose |
| --- | --- |
| `GET /template-imports` | Inspect registry access, permitted credential metadata and the latest 50 jobs. |
| `POST /template-imports` | Submit JSON with `name`, `image` and optionally `credentialID`. |
| `GET /template-imports/{id}` | Inspect `status`, `stage`, `logs` and any `error`. |
| `GET /template-imports/{id}/memory` | Inspect template memory after starting instances. |
| `POST /template-imports/{id}/retry` | Retry a failed job after fixing its cause. Upload the archive again if it expired. |
| `POST /template-imports/{id}/check` | Check the source of a ready registry job and rebuild if its digest changed. |
| `POST /template-imports/{id}/stop` | Disable future automatic checks. In-flight work may finish. |
| `POST /template-imports/credentials` | Store `name`, `registry`, `username` and `password`. Use the returned ID for the same workspace and host. |
| `DELETE /template-imports/credentials/{id}` | Remove a credential. Stop automatic checks relying on it first. |

Set `cpuCount`, `memoryMB` and `diskSizeMB` for resources. Use `initCommand` for initialization and `readyCommand` for a probe that exits with zero when ready. Set `prewarm` from 0 to 2 for idle capacity and `snapshot: true` to request an initialized snapshot. Reserve quota for these resources.

## Measure shared file pages

After launching multiple instances, query the job's `/memory` endpoint with the same workspace permissions. Compare `sampled` with `instances` before interpreting the result. Up to 32 running instances contribute one view each, selected by the largest template file RSS among the first 64 tasks in each cgroup. `sharedRatio` estimates the share of RSS saved from file-backed mappings using `(rssBytes - pssBytes) / rssBytes`. A null ratio means there was no measurable sample. Anonymous heaps and work files are excluded.

## Diagnose a job or update a template

The worker claims a queued job from PostgreSQL, pins the source digest, converts the image to OCI, checks it, injects the guest and runs an isolated trial. The resulting `imageDigest` can differ from `sourceDigest`. Use `autoUpdate: true` on a tag to check hourly. For reproducible deployments, use a repository followed by `@sha256:` and its digest and leave automatic updates disabled.

- **Queued**. Verify the worker and registry list. A workspace can have two outstanding jobs and submit ten imports in 24 hours.
- **Pull or scan failed**. Check the repository, architecture, registry access and scanning policy. Never paste credentials into the image address.
- **Trial failed**. Check the image entrypoint, working directory and probe under UID 1000. Write temporary data to `/tmp` and persistent work to `/home/user`.
- **Initialization failed**. Check quota, node capacity and the current template revision before retrying. Check for an existing template before submitting a second import.

Review version history before rolling back. Stop automatic updates first to avoid following the tag again. See [file-backed memory sharing](benchmarks.md) for the difference between shared image files and private application heaps.
