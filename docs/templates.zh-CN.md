# 从 Dockerfile 构建模板

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](templates.md)

在已安装 OpenSandbox 的 Linux 主机上以 root 执行。需要 Docker、Buildx、支持 OCI 目录导出的 BuildKit 构建器和 skopeo。若默认 Docker 驱动不支持 OCI 导出，可创建独立构建器并只为本次命令选择它。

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

运行前检查 Dockerfile、基础镜像、构建器地址和目录内容。生产构建建议固定基础镜像摘要，用 `.dockerignore` 排除凭据。指定 `--trust-context` 表示允许当前 BuildKit 构建器读取上下文并执行构建指令，构建网络和缓存遵循该构建器配置。不要用服务状态目录或未审查的租户上传目录作为上下文。受限在线任务请参阅[隔离构建](template-builds.zh-CN.md)。

默认目标为 `linux/amd64`，也可指定 `linux/arm64`。跨架构 RUN 需要构建器支持目标架构。构建只导出单平台 OCI 目录，随后走同一导入流程，退出时清理临时目录。BuildKit 缓存由操作者管理。

## 直接导入

```bash
./opensandbox template-import /absolute/path/to/oci-layout example linux/amd64
./opensandbox template-import "docker.io/library/alpine@sha256:${DIGEST_HEX}" example linux/amd64
```

本地来源须为单镜像 OCI layout 绝对目录。仓库来源用完整摘要固定版本。配置对象存储时在导入进程中保留相应服务环境。核对输出 JSON 中的名称、平台和摘要，导入成功后仍需在目标执行环境验证实例启动及文件读取。导入文件位于基础运行环境的 `/opt/imported` 下，示例文件为 `/opt/imported/message`。不会自动执行镜像的 ENTRYPOINT 或 CMD。可运行 `bash tests/template-build.sh` 检查构建、导入和落盘文件。
