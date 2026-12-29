# Isolated builds and template publication

[Home](../README.md) · [Documentation](README.md) · [简体中文](template-builds.zh-CN.md)

Use `--isolated` to build the complete sandbox root filesystem with a dedicated builder and verify the result. This administrator command registers a public image alias. For a private workspace image, use a workspace build job or [import a Docker image](docker-images.md). To copy files into the built-in runtime, see [trusted local builds](templates.md).

Run as root from a Linux checkout with the base image and updated guest installed. Install buildctl, skopeo, umoci, patchelf, Syft, Grype, Cosign 2.x and jq. Use dedicated rootless BuildKit with OCI process isolation. Separate nodes and caches by tenant. Socket ownership checks alone cannot establish process privileges. Verify host UID, mappings, mounts, networking and process isolation separately.

```bash
export OPENSANDBOX_BUILDKIT_ADDR=unix:///run/user/1001/buildkit/buildkitd.sock
export OPENSANDBOX_SIGN_KEY=/secure/keys/cosign.key
export OPENSANDBOX_VERIFY_KEY=/secure/keys/cosign.pub
export GRYPE_DB_CACHE_DIR=/var/cache/opensandbox/grype
grype db update
grype db status
./opensandbox template-build --isolated deploy/templates/python python-example linux/amd64
```

The administrator build uses the build client’s Docker credential session for private registries. Set `DOCKER_CONFIG` as needed. Optional `OPENSANDBOX_BUILD_CACHE` points to a dedicated writable registry tag. BuildKit’s `mode=max` exports intermediate build results. Keep these caches private to one tenant and keep secrets out of the image. Online jobs use an empty credential directory and `--no-cache`. Store signing keys outside the context, use absolute paths and supply `COSIGN_PASSWORD` securely.

First import requires curl and [Astral standalone CPython](https://github.com/astral-sh/python-build-standalone/releases/tag/20261215). Offline installations can prepopulate `.cache/cpython-3.12.16+20261215-<arch>-unknown-linux-gnu-install_only_stripped.tar.gz` for x86_64 or aarch64. Every read verifies the pinned SHA-256. Packaging includes only private interpreter libraries, the standard library and linked dependencies.

The build exports a single-platform OCI directory matching the local guest architecture. Import adds the guest, private loader and Python runtime. Leave `/.opensandbox` free and provide `/bin` as a directory or a link to `usr/bin` or `/usr/bin`. Sandboxes use UID 1000 and a read-only root. The guest honors `Env`, `Entrypoint`, `Cmd` and `WorkingDir`.

For direct import, use `OPENSANDBOX_ATTEST=1 ./opensandbox template-import --rootfs SOURCE NAME` to request scanning and verification. Pin a remote source with `@sha256:` and its digest. Omitting `--rootfs` places the source files under `/opt/imported`.

Isolated builds generate SPDX JSON after injection. Grype findings at High or Critical block publication. Otherwise the system signs the OCI manifest digest together with both report SHA-256 values and verifies before publishing. Local evidence lives under `.cache/attestations/<image-digest>/<scan-id>/`. Verification uses a local public key without transparency log upload. No OCI signature is pushed to the registry. Failed scans and signature checks discard temporary reports.

**Build verification and distribution have separate keys.** Cosign signs the scan evidence. [Signed v2 distribution](distribution.md) is optional and uses Ed25519 to bind the runtime digest, sharing scope and read-only image data. With a configured publisher, administrator builds use `public` and online workspace builds use the workspace scope. Only identical file contents within a scope are candidates for [file sharing](implementation/distribution.md). A successful scan alone says nothing about a worker’s cache.

## Reproduce the checks

Run both scripts in a test checkout with an updated local vulnerability database. They use temporary keys and contexts independent of remote base images. The second requires cc with static linking, unshare and chroot. Success retains the image and evidence and removes temporary aliases.

```bash
bash tests/template-attest.sh
bash tests/template-isolated.sh
```

The following results describe a 2026-12-25 run in a temporary Linux amd64 directory. Repeat the tests for your build and current vulnerability database. Official GitHub release assets matched SHA-256 values from the release API. BuildKit v0.35.2 used isolated user, mount and network namespaces, internal UID 0 mapped to host UID 100000, native snapshots and OCI sandbox process mode. Tools included Syft v1.58.0, Grype v0.124.0 and Cosign v2.6.1. Database v6.1.11 was built on 2026-12-24 at 06:22 UTC.

| Check | Result | Scope |
| --- | --- | --- |
| Dockerfile COPY, RUN and OCI export | Passed | Docker socket and signing path variables were absent. No private registry or remote cache. |
| Missing BuildKit socket | Passed | Build rejected without an alias. |
| Clean scratch image | Passed | Syft generated SPDX, Grype found no matches, Cosign verified and tampered evidence failed. |
| Initial host BusyBox and older Python | Failed | Grype blocked publication. Independent SBOM review of the same recipe matched BusyBox 1.36.1 (1), Python 3.12.3 (25) and systemd 255.4-1ubuntu8.18 (1). Distribution backports remain unverified. |
| Static probe and minimal guest rerun | Passed | Rootless build, scanning, verification, alias publication and tamper rejection passed. The guest ran Python 3.12.16 as UID 1000 and imported ssl, sqlite3 and hashlib. |
| Official templates, private authentication and remote caching | Untested | The ten deploy/templates recipe directories were not individually built and verified. |

After dependency replacement the signature passed but scratch extraction inherited root permissions 0700. Explicit root metadata in the injected layer fixed permissions to 0755. The published manifest was `sha256:fd0c50eee3d5f4f3777322839c97b01a7d742eac8d795d9082a1ddea26ecb4b8`. The temporary environment was removed. This check covered chroot in isolated Linux namespaces and excluded gVisor scheduling.

Grype reported zero High or Critical matches, 28 Medium, two Low and two Negligible. Incomplete Ubuntu release information may have reduced coverage. No exemptions were used.

Check both guest libraries and the user image. Update dependencies, verify distribution fixes, rebuild the base and retest. Keep vulnerability thresholds intact.

## Online build integration with gVisor

Configure dedicated tools, signing keys and vulnerability data. Point OPENSANDBOX_BUILD_BASE at a trusted SHA-256-pinned image containing /bin/sh, /bin/bash and grep. Run `bash tests/template-gvisor.sh`. This exercises deploy/template-online.sh through private import without global aliases. The test creates isolated runsc state and removes the guest and state on exit. Provide .cache/runsc and the base guest on the test host. Host resources are used without checking cgroup limits.

In the 2026-12-25 test run, the integration check passed. BuildKit fetched a digest-pinned image from a temporary registry in a dedicated network namespace and ran COPY, WORKDIR and offline RUN. Image `sha256:191ff0a46821f223ea497efb54ec44905c469c7975bd43dd1a67568f4768ccd5` passed scanning and local signature verification, then booted read-only under runsc release-20260810.0 systrap. UID 1000 verified /app/hello.txt with grep. Guest RPC ran Python 3.12.16 and imported ssl and sqlite3. Private credentials and remote caching remain untested. tests/template-online.mjs covers queueing and workspace isolation separately.
