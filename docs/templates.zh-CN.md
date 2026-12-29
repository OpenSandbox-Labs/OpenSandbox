# 从 Dockerfile 构建模板

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](templates.md)

管理员可用以下方式向内置运行环境添加文件。示例会把 `message` 放到 `/opt/imported/message`，并在本机创建**公共镜像别名**。如需工作区私有模板或希望运行镜像入口，请用 [Docker 镜像导入](docker-images.zh-CN.md)。构建完整根文件系统并在发布前扫描，见[隔离构建](template-builds.zh-CN.md)。

在已安装的 Linux 工程目录以 root 执行，准备好基础镜像、Docker、Buildx、skopeo 和 umoci。示例创建支持 OCI 目录导出的 BuildKit 构建器，已有同名构建器时跳过第一条命令。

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

运行前检查 Dockerfile、基础镜像、构建器地址和目录内容。生产构建建议固定基础镜像摘要，用 `.dockerignore` 排除凭据。指定 `--trust-context` 表示允许当前 BuildKit 构建器读取上下文并执行构建指令，构建网络和缓存遵循该构建器配置。不要用服务状态目录或未审查的租户上传目录作为上下文。受限在线任务请参阅[隔离构建](template-builds.zh-CN.md)。

默认目标为 `linux/amd64`，arm64 主机改用 `linux/arm64`。导入器要求目标架构与本机 Guest 一致。BuildKit 导出单平台 OCI 目录，脚本在导入后清理导出目录。构建器、缓存和示例上下文由操作者管理。

## 直接导入

已有镜像时，下面两种来源任选一种。`DIGEST_HEX` 填写仓库镜像摘要的 64 位小写十六进制值。

```bash
./opensandbox template-import /absolute/path/to/oci-layout example-local linux/amd64
./opensandbox template-import "docker.io/library/alpine@sha256:${DIGEST_HEX:?}" example-pinned linux/amd64
```

本地来源须为单镜像 OCI 布局的绝对目录，仓库来源用完整摘要固定版本。配置对象存储时，导入进程要保留相应服务环境。以上命令不会自动执行源镜像的 `ENTRYPOINT` 或 `CMD`。

核对输出 JSON 中的 `name`、`platform`、`mount` 和 `image`。最后一项是去除 `sha256:` 前缀的运行镜像摘要。用示例生成的镜像创建模板，在沙箱内执行 `cat /opt/imported/message`，预期得到 `hello`。另可运行 `bash tests/template-build.sh` 独立检查构建、导入和落盘文件。

[默认加载路径](lazy.zh-CN.md)按摘要保留完整的 OCI 镜像。在 [v2 签名发布机](distribution.zh-CN.md)上，上述管理员命令还可以将镜像发布到 `public` 域，复用域内内容相同的只读文件。只使用经批准可供公共模板使用的内容。
