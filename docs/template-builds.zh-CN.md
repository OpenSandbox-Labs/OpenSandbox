# 隔离构建与模板发布

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](template-builds.md)

使用 `--isolated`，通过专用构建器构建完整的沙箱根文件系统并校验产物。此管理员命令会登记公共镜像别名。工作区私有镜像请使用工作区在线构建任务或 [Docker 镜像导入](docker-images.zh-CN.md)。向内置运行环境添加文件，见[受信本地构建](templates.zh-CN.md)。

在安装好基础镜像和新版 Guest 的 Linux 工程目录以 root 操作。构建机需要 buildctl、skopeo、umoci、patchelf、Syft、Grype、Cosign 2.x 和 jq。使用专属 rootless BuildKit，保留 OCI 进程隔离，按租户隔离构建节点及缓存。脚本检查 Unix socket 的属主，无法据此证明实际进程权限。部署者应另查宿主 UID、用户映射、挂载、网络和进程隔离。

```bash
export OPENSANDBOX_BUILDKIT_ADDR=unix:///run/user/1001/buildkit/buildkitd.sock
export OPENSANDBOX_SIGN_KEY=/secure/keys/cosign.key
export OPENSANDBOX_VERIFY_KEY=/secure/keys/cosign.pub
export GRYPE_DB_CACHE_DIR=/var/cache/opensandbox/grype
grype db update
grype db status
./opensandbox template-build --isolated deploy/templates/python python-example linux/amd64
```

管理员构建通过客户端的 Docker 凭据会话访问私有仓库，可按需设置 `DOCKER_CONFIG`。远程缓存可用 `OPENSANDBOX_BUILD_CACHE` 指向有读写权限的独立仓库标签。BuildKit 的 `mode=max` 会导出中间构建结果。按租户隔离这些缓存，禁止把密钥写入镜像。在线任务使用独立空凭据目录和 `--no-cache`。签名密钥放在构建上下文之外，使用绝对路径，通过安全渠道注入 `COSIGN_PASSWORD`。

首次导入需要 curl 和 [Astral 的独立 CPython 发布包](https://github.com/astral-sh/python-build-standalone/releases/tag/20261215)。离线部署可预置 `.cache/cpython-3.12.16+20261215-<架构>-unknown-linux-gnu-install_only_stripped.tar.gz`，架构取 x86_64 或 aarch64。每次读取均校验脚本内固定的 SHA-256。只打包私有解释器库、标准库和实际链接依赖。

构建输出与本机 Guest 架构匹配的单平台 OCI 目录。导入时加入 Guest、私有动态加载器和 Python 运行库。镜像须保留 `/.opensandbox` 路径供平台使用，并提供 `/bin` 目录或指向 `usr/bin`、`/usr/bin` 的链接。沙箱使用 UID 1000 和只读根。Guest 读取镜像配置中的 `Env`、`Entrypoint`、`Cmd` 和 `WorkingDir`。

直接导入并执行扫描验签，请用 `OPENSANDBOX_ATTEST=1 ./opensandbox template-import --rootfs SOURCE NAME`。远端来源使用仓库名加 `@sha256:` 和摘要。省略 `--rootfs` 时，源镜像文件将放在 `/opt/imported` 下。

隔离构建默认对注入后的镜像生成 SPDX JSON，Grype 命中 High 或 Critical 时阻止发布。通过后将 OCI 清单摘要与两份报告的 SHA-256 一起签名，验签成功才发布。证据保存在本机 `.cache/attestations/<镜像摘要>/<扫描编号>/`。使用本地公钥校验，未上传透明日志。不会向 Registry 推送 OCI 签名。扫描或验签失败时，临时报告随暂存目录清理。

**构建验签与镜像分发使用不同的密钥。** Cosign 为扫描证据签名。可选的 [v2 签名分发](distribution.zh-CN.md)使用 Ed25519 绑定运行镜像摘要、共享域及只读镜像数据。配置签名发布机后，管理员构建使用 `public` 域，工作区在线构建使用所属工作区的域。只有同一域内内容相同的文件才可能[共享](implementation/distribution.zh-CN.md)。扫描通过无法说明 Worker 的缓存状态。

## 复测

在测试工程执行下列脚本。两者使用临时测试密钥和已更新的本地漏洞库，构建上下文不依赖远程基础镜像。第二项需要能编译静态程序的 cc、unshare 和 chroot，成功后保留镜像和证据，删除临时别名。

```bash
bash tests/template-attest.sh
bash tests/template-isolated.sh
```

下表记录 2026-12-25 在独立 Linux amd64 临时目录中的实测结果。请按当前构建版本和漏洞库重新验证。工具包从各项目官方 GitHub Releases 下载并与 Release API 提供的 SHA-256 核对。BuildKit v0.35.2 运行于独立用户、挂载及网络命名空间，内部 UID 0 映射到宿主 UID 100000，使用 native 快照和 OCI sandbox 进程模式。Syft v1.58.0、Grype v0.124.0、Cosign v2.6.1，漏洞库 v6.1.11 构建于 2026-12-24 06:22 UTC。

| 验证项 | 结果 | 实际边界 |
| --- | --- | --- |
| Dockerfile COPY、RUN、OCI 导出 | 通过 | 构建中未见 Docker socket 和签名路径变量。未连接私库或远程缓存 |
| 缺失 BuildKit socket | 通过 | 拒绝构建，未生成别名 |
| 干净 scratch 镜像 | 通过 | Syft 生成 SPDX，Grype 零匹配，Cosign 验签通过，改写证据后拒绝 |
| 初测，宿主 BusyBox 和旧 Python | 失败 | Grype 达到拒绝阈值，未发布别名。独立复查相同构建配方的 SBOM 匹配 BusyBox 1.36.1（1 条）、Python 3.12.3（25 条）和 systemd 255.4-1ubuntu8.18（1 条），发行版补丁回补状态尚未核实 |
| 复测，静态探针与最小 guest | 通过 | rootless 构建、扫描、验签、别名发布、证据篡改拒绝均通过。以 UID 1000 启动 guest，实际执行 Python 3.12.16，成功导入 ssl、sqlite3、hashlib |
| 官方模板、私库认证和远程缓存 | 未验证 | deploy/templates 的十个目录是构建配方，未逐个构建和验收 |

初次更换依赖后，签名已通过，但 scratch 解包继承了 0700 根目录权限。修复后注入层显式写入根目录元数据，实测根权限 0755。最终发布清单为 `sha256:fd0c50eee3d5f4f3777322839c97b01a7d742eac8d795d9082a1ddea26ecb4b8`，测试完成后已清理临时环境。验证范围为独立 Linux 命名空间中的 chroot，未覆盖 gVisor 调度。

Grype 未匹配到 High 或 Critical，匹配 Medium 28 条、Low 2 条、Negligible 2 条。扫描器提示 Ubuntu 发行版信息不完整，漏洞数据可能缺失。没有使用豁免规则。

排查时同时核对 guest 携带的运行库和用户镜像。优先更新依赖、复核发行版修复信息，再重建基础镜像并复测。不要为通过测试降低漏洞门禁。

## 在线构建脚本与 gVisor 联测

在已配置专用工具、签名密钥和漏洞数据库的测试工程中，将 OPENSANDBOX_BUILD_BASE 指向按 SHA-256 固定的受信镜像。镜像需提供 /bin/sh、/bin/bash 和 grep。执行 `bash tests/template-gvisor.sh`。脚本对接在线任务使用的 deploy/template-online.sh，按私有构建导入，不生成全局别名。测试为 runsc 创建独立状态目录，退出时删除客体和目录。测试主机需有 .cache/runsc 和基础 guest。计算资源由测试主机提供，该脚本不验证 cgroup 限额。

2026-12-25 的联测通过。BuildKit 从专用网络命名空间内的临时 Registry 按摘要拉取镜像，执行 COPY、WORKDIR 和断网 RUN。最终镜像 `sha256:191ff0a46821f223ea497efb54ec44905c469c7975bd43dd1a67568f4768ccd5` 通过扫描与本地公钥验签，并以只读根在 runsc release-20260810.0 的 systrap 模式启动。UID 1000 通过 grep 校验 /app/hello.txt，guest RPC 成功执行 Python 3.12.16 并导入 ssl 和 sqlite3。此项未验证私库凭据、远程缓存，控制面排队和工作区隔离由 tests/template-online.mjs 另测。
