# Build a template from a Dockerfile

[Home](../README.md) · [Documentation](README.md) · [简体中文](templates.zh-CN.md)

Run as root on Linux with OpenSandbox installed. Install Docker, Buildx, a BuildKit builder supporting OCI directory export and skopeo. If the default Docker driver lacks OCI export, create a separate builder and select it for this command only.

```bash
docker buildx create --name os-builder --driver docker-container
docker buildx inspect os-builder --bootstrap
mkdir -p /tmp/os-example
printf 'hello\n' >/tmp/os-example/message
cat >/tmp/os-example/Dockerfile <<'DOCKERFILE'
FROM alpine:3.21
COPY message /message
DOCKERFILE
BUILDX_BUILDER=os-builder ./opensandbox template-build --trust-context /tmp/os-example example linux/amd64
```

Review the Dockerfile, base image, builder endpoint and directory. Pin production base digests and exclude credentials via `.dockerignore`. With `--trust-context` you authorize the selected BuildKit builder to read the context and execute instructions using its network and cache settings. Never use service state or unreviewed tenant uploads as the context. For restricted online jobs see [isolated builds](template-builds.md).

The default target is `linux/amd64`. You can select `linux/arm64`. Cross-platform RUN instructions require builder support for the target. The builder exports a single-platform OCI directory for import and removes temporary files on exit. Operators manage BuildKit cache.

## Direct import

```bash
./opensandbox template-import /absolute/path/to/oci-layout example linux/amd64
./opensandbox template-import "docker.io/library/alpine@sha256:${DIGEST_HEX}" example linux/amd64
```

Use an absolute, single-image OCI layout directory locally or a full registry digest remotely. Preserve service environment settings when object storage is enabled. Check the returned JSON name, platform and digest, then confirm startup and file access in the target environment. This workflow places imported files under `/opt/imported` in the base runtime, including `/opt/imported/message` in the example. ENTRYPOINT and CMD do not run automatically. Run `bash tests/template-build.sh` to verify build, import and file contents.
