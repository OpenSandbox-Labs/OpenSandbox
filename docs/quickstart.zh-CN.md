# 快速入门

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](quickstart.md)

**推荐使用 Docker Compose 部署。** Compose 启动 API、用户控制台、管理控制台、PostgreSQL、Redis、MinIO 和监控组件。同一台 Linux 主机上的 gVisor Worker 负责执行沙箱任务。

准备一台 Ubuntu 24.04 x86-64 主机，启用 systemd 和 cgroup v2，确保可访问公网并使用 sudo。建议预留 4 核 CPU、8 GiB 内存和 40 GiB 可用磁盘。预先安装 Git、curl、Docker Engine 和 Docker Compose v2.40 或更高版本，确认当前账号有权运行 Docker。

需要通过 SSH 纳管远程 Worker 时，选择[原生安装](deployment/README.zh-CN.md#b-原生安装)。同一台主机只选一种方式，避免端口冲突。

## 使用 Docker Compose 启动控制面

在**终端 1** 使用全新目录检出代码。控制面镜像和 Worker 使用同一个版本。后续启动时，Compose 会从项目的 `.env` 读取镜像配置。

```bash
git clone --branch v1.0 --depth 1 https://github.com/OpenSandbox-Labs/OpenSandbox.git
cd OpenSandbox
echo 'OPENSANDBOX_IMAGE=opensandboxlabs/opensandbox:v1.0' >> .env
docker pull opensandboxlabs/opensandbox:v1.0
docker compose up -d --no-build --wait
curl -fsS http://127.0.0.1:18789/controlz
```

确认 `/controlz` 返回的 `status` 为 `ready`，PostgreSQL 和 Redis 都为 `up`。此时 `workers` 为 0，`/readyz` 返回 HTTP 503 属于正常现象。

## 启动宿主机 Worker

在同一台服务器另开**终端 2**，进入刚才克隆的目录。安装脚本会构建运行时和沙箱根文件系统。Worker 在前台运行，请保持终端开启。

```bash
cd OpenSandbox
sudo bash install.sh compose-worker
```

回到**终端 1**，等待以下检查返回 `status` 为 `ready`，且 `workers` 至少为 1。

```bash
curl -fsS http://127.0.0.1:18789/readyz
```

## 从本机访问控制台

如果浏览器和服务在同一台机器上，可以跳过这一步。否则请在本机执行以下命令，将 `user@server` 换成服务器的 SSH 登录地址，保持终端开启。

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18789:127.0.0.1:18789 user@server
```

在终端 1 生成工作区的一次性登录链接。

```bash
docker compose exec api opensandbox link
```

在浏览器中打开完整链接，保留 `#` 后的内容。如需访问管理控制台，运行 `docker compose exec api opensandbox admin`。请勿分享登录链接。

## 运行 SDK 示例

1. 在 **API Keys** 中创建工作区级密钥，授予查看元数据、管理生命周期、执行命令和代码、读写文件权限。只对已有沙箱授权的密钥无法创建新实例。
2. 在本机准备 Bash 和 Node.js 22 或更高版本。如果本机尚无源码，请先克隆仓库。进入仓库根目录，执行以下命令。SDK 的管理请求和沙箱请求都通过本机网关发送。

```bash
npm ci --prefix tests --ignore-scripts
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp '工作区 API Key：' E2B_API_KEY && echo
export E2B_API_KEY
node tests/quickstart.mjs
unset E2B_API_KEY
```

[示例脚本](../tests/quickstart.mjs) 写入三行数据，通过 Shell 统计行数，在解释器里保存一个数值。暂停并重新连接后，脚本对比文件结果和解释器变量，输出 `count=3`，最后释放沙箱。已验证的 SDK 版本与操作范围见[兼容性矩阵](../protocol-support.json)。

## 日常操作与排障

在终端 1 查看组件状态和 API 日志。初始化容器以状态码 0 退出属于正常现象。如果就绪检查持续返回 503，请查看终端 2 中的 Worker 日志。

```bash
docker compose ps -a
docker compose logs --tail 100 api
```

停止时先在终端 2 按 Ctrl+C，再在终端 1 执行 `docker compose down`。保留命名卷和 `.state/` 目录。重启时运行 `docker compose up -d --no-build --wait`，再启动宿主机 Worker。监控、备份和源码构建详见 [Compose 指南](compose.zh-CN.md)。
