# Isolated builds and template publication

[Home](../README.md) · [Documentation](README.md) · [简体中文](template-builds.zh-CN.md)

Administrators should work from a Linux checkout with the base image and updated guest installed. Install buildctl, skopeo, umoci, patchelf, Syft, Grype, Cosign 2.x and jq. Use dedicated rootless BuildKit with OCI process isolation. Separate nodes and caches by tenant. Socket ownership checks alone cannot establish process privileges. Verify host UID, mappings, mounts, networking and process isolation separately.

```bash
export OPENSANDBOX_BUILDKIT_ADDR=unix:///run/user/1001/buildkit/buildkitd.sock
export OPENSANDBOX_SIGN_KEY=/secure/keys/cosign.key
export OPENSANDBOX_VERIFY_KEY=/secure/keys/cosign.pub
export GRYPE_DB_CACHE_DIR=/var/cache/opensandbox/grype
grype db update
grype db status
./opensandbox template-build --isolated deploy/templates/python python-example linux/amd64
```

Private registries use the build client's Docker credential session. Set DOCKER_CONFIG as needed. For remote caching point OPENSANDBOX_BUILD_CACHE at a dedicated writable registry tag. mode=max exports intermediate layers. Never share caches across tenants or embed secrets in layers. Online jobs use separate empty credentials and --no-cache. Keep signing keys on the build client outside the context, use absolute paths and inject COSIGN_PASSWORD securely.

First import requires curl and [Astral standalone CPython](https://github.com/astral-sh/python-build-standalone/releases/tag/20261215). Offline installations can prepopulate `.cache/cpython-3.12.16+20261215-<arch>-unknown-linux-gnu-install_only_stripped.tar.gz` for x86_64 or aarch64. Every read verifies the pinned SHA-256. Packaging includes only private interpreter libraries, the standard library and linked dependencies.

The build exports a single-platform OCI directory. Import preserves image layers and adds the guest, private loader and Python runtime. Images need /bin or a standard link to usr/bin. Sandboxes retain UID 1000 and a read-only root. The guest honors Env, Entrypoint, Cmd and WorkingDir. Direct `./opensandbox template-import --rootfs SOURCE NAME` requires explicit OPENSANDBOX_ATTEST=1 for scanning and signature verification. Pin remote SOURCE with @sha256. Omitting --rootfs retains legacy /opt/imported behavior. Reserve --trust-context for administrator-trusted inputs.

Isolated builds generate SPDX JSON after injection. Grype findings at High or Critical block publication. Otherwise the system signs the OCI manifest digest together with both report SHA-256 values and verifies before publishing. Local evidence lives under `.cache/attestations/<image-digest>/<scan-id>/`. Verification uses a local public key without transparency log upload. The signature covers evidence files. No OCI signature is pushed to the registry. Failures remove temporary reports with staging files.

## Reproduce the checks

Run both scripts in a test checkout with an updated local vulnerability database. They use temporary keys and contexts independent of remote base images. The second requires cc with static linking, unshare and chroot. Success preserves content-addressed cache and evidence and removes temporary aliases.

```bash
bash tests/template-attest.sh
bash tests/template-isolated.sh
```

The 2026-12-25 run used a temporary Linux amd64 directory. Official GitHub release assets matched SHA-256 values from the release API. BuildKit v0.35.2 used isolated user, mount and network namespaces, internal UID 0 mapped to host UID 100000, native snapshots and OCI sandbox process mode. Tools included Syft v1.58.0, Grype v0.124.0 and Cosign v2.6.1. Database v6.1.11 was built on 2026-12-24 at 06:22 UTC.

| Check | Result | Scope |
| --- | --- | --- |
| Dockerfile COPY, RUN and OCI export | Passed | Docker socket and signing path variables were absent. No private registry or remote cache. |
| Missing BuildKit socket | Passed | Build rejected without an alias. |
| Clean scratch layer | Passed | Syft generated SPDX, Grype found no matches, Cosign verified and tampered evidence failed. |
| Initial host BusyBox and older Python | Failed | Grype blocked publication. Independent SBOM review of the same recipe matched BusyBox 1.36.1 (1), Python 3.12.3 (25) and systemd 255.4-1ubuntu8.18 (1). Distribution backports remain unverified. |
| Static probe and minimal guest rerun | Passed | Rootless build, scanning, verification, alias publication and tamper rejection passed. The guest ran Python 3.12.16 as UID 1000 and imported ssl, sqlite3 and hashlib. |
| Official templates, private authentication and remote caching | Untested | The ten deploy/templates recipe directories were not individually built and verified. |

After dependency replacement the signature passed but scratch extraction inherited root permissions 0700. Explicit root metadata in the injected layer fixed permissions to 0755. The published manifest was `sha256:fd0c50eee3d5f4f3777322839c97b01a7d742eac8d795d9082a1ddea26ecb4b8`. The temporary environment was removed. This check covered chroot in isolated Linux namespaces and excluded gVisor scheduling.

Grype reported zero High or Critical matches, 28 Medium, two Low and two Negligible. Incomplete Ubuntu release information may have reduced coverage. No exemptions were used.

Check both guest libraries and the user image. Update dependencies, verify distribution fixes, rebuild the base and retest. Keep vulnerability thresholds intact.

## Online build integration with gVisor

Configure dedicated tools, signing keys and vulnerability data. Point OPENSANDBOX_BUILD_BASE at a trusted SHA-256-pinned image containing /bin/sh, /bin/bash and grep. Run `bash tests/template-gvisor.sh`. This exercises deploy/template-online.sh through private import without global aliases. The test creates isolated runsc state and removes the guest and state on exit. Provide .cache/runsc and the base guest on the test host. Host resources are used without checking cgroup limits.

Passed on 2026-12-25. BuildKit fetched a digest-pinned image from a temporary registry in a dedicated network namespace and ran COPY, WORKDIR and offline RUN. Image `sha256:191ff0a46821f223ea497efb54ec44905c469c7975bd43dd1a67568f4768ccd5` passed scanning and local signature verification, then booted read-only under runsc release-20260810.0 systrap. UID 1000 verified /app/hello.txt with grep. Guest RPC ran Python 3.12.16 and imported ssl and sqlite3. Private credentials and remote caching remain untested. tests/template-online.mjs covers queueing and workspace isolation separately.
