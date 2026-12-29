# Turn a Docker image into a sandbox template

[Documentation](README.md) · [简体中文](docker-images.zh-CN.md)

Import a Linux image from a registry or a local `docker save` archive to create a **private workspace template**. The image runs under gVisor with UID 1000 and a read-only root filesystem. Choose an image that starts without privileges, a Docker socket or host devices. Leave `/.opensandbox` free for the runtime and provide `/bin` as a directory or a link to `usr/bin` or `/usr/bin`.

For administrator-managed images built from source, see [Dockerfile builds](templates.md). To try a public registry image with the default import policy, skip to [Create a template](#create-a-template).

## Configure import policy

Operators can set a global import policy in the admin console or select a workspace to override individual fields. The default settings are shown below.

```json
{
  "enabled": true,
  "registries": ["docker.io", "ghcr.io"],
  "uploadGiB": 10,
  "expandedGiB": 30,
  "concurrency": 2,
  "daily": 10,
  "minFreeGiB": 5
}
```

Use `/admin/api/import-policy` for the global policy. Append `?team=<workspace ID>` to target a workspace. `GET` returns the effective values. `PUT` replaces all settings at that scope. For example, sending `{"daily":20}` for a workspace makes every other field inherit the global value. `DELETE` clears the selected scope, restoring inheritance for a workspace or defaults for the global policy.

On a [Compose installation](quickstart.md), check that the host worker has `skopeo`, `umoci`, `patchelf`, `bubblewrap` and `curl`. Set `OPENSANDBOX_IMAGE_IMPORT=0` to exclude a worker even when policy allows imports. `OPENSANDBOX_REGISTRIES` supplies a comma-separated fallback when no policy specifies registries. Restart affected services after changing environment variables.

For Harbor or Alibaba Cloud ACR, add the exact host to `registries`, optionally with a port but without a scheme or path. Check that the worker trusts the certificate and can reach authentication and blob endpoints. After its next heartbeat, check `enabled`, `registries` and `policy` in `GET /template-imports` with an unrestricted workspace key. If imports are unavailable, check pool access, worker health and free disk space. Before injection the worker checks for at least twice the measured expanded size plus `minFreeGiB` on the cache filesystem. Allow additional space for [signed distribution](distribution.md) if enabled.

Imports perform static image checks. To require vulnerability scanning and signature verification, provision Syft, Grype, cosign and signing keys as in [Build and verification](template-builds.md) and set `OPENSANDBOX_ATTEST=1` on the worker. Reject images containing credentials, including secrets in old layers.

For private CAs, install the public CA certificate on the worker at `/etc/containers/certs.d/<host:port>/ca.crt`. Use uncompressed or gzip OCI layers with at most `expandedGiB` (30 GiB by default) of expanded tar data across all layers. Manual retries and update checks count toward the daily import limit.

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
    result = box.run(["/usr/local/bin/python", "-V"])
    if result["exitCode"] != 0:
        raise RuntimeError(result["stderr"].decode())
    print(result["stdout"].decode().strip())
```

The [Python SDK](../sdk/python/README.md) example prints the image’s Python version and cleans up the instance. The template remains available. In the import details, use the job `id` to track progress, `templateID` to [start a sandbox](guides/e2b.md) and `imageDigest` to identify the runtime image. The registry or archive `sourceDigest` can differ after conversion and guest injection.

With [signed v2 distribution](distribution.md) enabled on the publisher and worker, the platform can reuse identical read-only files from other templates in this workspace. The service assigns the private scope. A `ready` import confirms template publication, while each worker may still need to download data. Without signed distribution, workers can load [the complete OCI image](lazy.md).

## Upload a local image

Choose **Local archive** instead of Registry. Export one Linux image for the worker architecture using `docker save`. Do not include remote credentials or enable automatic updates for an archive.

```bash
docker save -o image.tar my-app:1.0
opensandboxctl import-image my-app --archive image.tar --wait
```

The console checks `multipart` in `GET /template-imports` before uploading directly to S3-compatible storage. The archive limit is `policy.uploadGiB` (10 GiB by default, adjustable from 1 to 150 GiB). Complete the upload within one hour. With 16 MiB parts, even the largest archive fits within 9,600 parts. Presigned URLs use the storage endpoint by default. If the browser cannot reach it, set `OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT` to a browser-accessible HTTPS endpoint. Local tests can use localhost. Configure MinIO CORS to allow `PUT` from the console origin and expose the `ETag` response header.

1. Send `{"name":"my-app","size":104857600}` to `POST /template-imports/uploads`, replacing `size` with the actual byte count. Include other template options alongside `name`. The response contains `id`, `partSize` and an ordered `urls` array.
2. Split the file into `partSize`-byte slices. The last may be shorter. `PUT` each slice directly to its corresponding presigned URL without the workspace key. Save the response `ETag` headers in part order.
3. Send `{"etags":["…","…"]}` to `POST /template-imports/uploads/{id}/complete` to receive the import job. To cancel before completion, use `DELETE /template-imports/uploads/{id}`.

Without S3, the legacy upload endpoint accepts up to 256 MiB. Send the raw tar body to `POST /template-imports/upload?name=my-app` with `Content-Type: application/octet-stream`. Keep sensitive data out of query parameters. A successful import releases the uploaded archive. Failed uploads retained for retry expire after 24 hours.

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

Set `cpuCount`, `memoryMB` and `diskSizeMB` for resources. For registry imports, use `initCommand` for initialization, `startCommand` at each start and `readyCommand` for a probe that exits with zero when ready. Set `prewarm` from 0 to 2 for idle capacity and `snapshot: true` to request an initialized snapshot. Reserve quota for these resources. The warm pool and initialized snapshot are separate from the read-only image cache. See [what a session preserves](implementation/runtime.md).

## Measure shared file pages

After launching multiple instances, query the job's `/memory` endpoint with the same workspace permissions. Compare `sampled` with `instances` before interpreting the result. Up to 32 running instances contribute one view each, selected by the largest template file RSS among the first 64 tasks in each cgroup. `sharedRatio` estimates the share of RSS saved from file-backed mappings using `(rssBytes - pssBytes) / rssBytes`. A null ratio means there was no measurable sample. Anonymous heaps and work files are excluded. The sample is for running instances of this template. It cannot tell you how many image bytes another template reused on disk. Compare the [signed manifests](implementation/distribution.md) for that.

## Diagnose a job or update a template

The worker claims a queued job from PostgreSQL, pins the source digest, converts the image to OCI, checks it, injects the guest and runs an isolated trial. Use `autoUpdate: true` on a tag to check hourly. For reproducible deployments, use a repository followed by `@sha256:` and its digest and leave automatic updates disabled.

- **Queued**. Verify the worker and registry list. Check the workspace limits for outstanding jobs (`concurrency`) and submissions in 24 hours (`daily`).
- **Pull or scan failed**. Check the repository, architecture, registry access and scanning policy. Never paste credentials into the image address.
- **Trial failed**. Check the image entrypoint, working directory and probe under UID 1000. Write temporary data to `/tmp` and session files to `/home/user`. Export results or use a persistent volume for data that must survive sandbox deletion.
- **Initialization failed**. Check quota, node capacity and the current template revision before retrying. Check for an existing template before submitting a second import.

Review version history before rolling back. Stop automatic updates first to avoid following the tag again. See [file-backed memory sharing](benchmarks.md) for the difference between shared image files and private application heaps.
