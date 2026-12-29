# Build a template from a Dockerfile

[Home](../README.md) · [Documentation](README.md) · [简体中文](templates.zh-CN.md)

Use this administrator workflow to add files to the built-in runtime. The example puts `message` at `/opt/imported/message` and creates a **public image alias** on this worker. For a private workspace template or an image whose entrypoint should run, use [Docker image import](docker-images.md). To build a complete root filesystem and scan it before publication, see [isolated builds](template-builds.md).

Run as root from an installed Linux checkout with the base image, Docker, Buildx, skopeo and umoci. The example creates a BuildKit builder with OCI directory export. If it already exists, skip the first command.

```bash
docker buildx create --name os-builder --driver docker-container
docker buildx inspect os-builder --bootstrap
context=$(mktemp -d)
printf 'hello\n' >"$context/message"
chmod 0644 "$context/message"
cat >"$context/Dockerfile" <<'DOCKERFILE'
FROM scratch
COPY message /message
DOCKERFILE
BUILDX_BUILDER=os-builder ./opensandbox template-build --trust-context "$context" example linux/amd64
```

Review the Dockerfile, base image, builder endpoint and directory. Pin production base digests and exclude credentials via `.dockerignore`. With `--trust-context` you authorize the selected BuildKit builder to read the context and execute instructions using its network and cache settings. Never use service state or unreviewed tenant uploads as the context. For restricted online jobs see [isolated builds](template-builds.md).

The default target is `linux/amd64`. Use `linux/arm64` on an arm64 host. The importer requires the target to match the installed guest architecture. BuildKit exports a single-platform OCI directory. The script removes that export after import. The builder, its cache and the example context remain under operator control.

## Direct import

If you already have an image, choose one of the following sources. Set `DIGEST_HEX` to the 64 lowercase hex characters of the registry digest.

```bash
./opensandbox template-import /absolute/path/to/oci-layout example-local linux/amd64
./opensandbox template-import "docker.io/library/alpine@sha256:${DIGEST_HEX:?}" example-pinned linux/amd64
```

Use an absolute path to a single-image OCI layout or a registry repository pinned by digest. Keep the service environment when using object storage. These commands do not run the source image’s `ENTRYPOINT` or `CMD`.

Check the JSON fields `name`, `platform`, `mount` and `image`. The last field is the runtime digest without `sha256:`. Use that image in a template and run `cat /opt/imported/message` in a sandbox built from the example. Expect `hello`. The independent `bash tests/template-build.sh` test checks the build, import and file on disk.

The [default loading path](lazy.md) keeps a complete OCI image per digest. On a [signed v2 publisher](distribution.md), the administrator commands above can also publish the resulting image in the `public` scope and reuse identical read-only files there. Use only content approved for public templates.
