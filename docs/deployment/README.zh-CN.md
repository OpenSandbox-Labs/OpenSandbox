# 部署手册

[文档](../README.zh-CN.md) · [English](README.md)

## 选择部署方式

| 目标 | 部署方式 | 执行边界 |
| --- | --- | --- |
| 首次运行与 SSH 扩容（推荐） | [Compose 发行版](../quickstart.zh-CN.md) | 单机 MinIO、systemd 管理的宿主机 Worker，可增加远程 Worker |
| 宿主机运行 API | 原生安装 | API 和 gVisor Worker 在宿主机运行，PostgreSQL 和 Redis 由 Compose 启动 |
| 演练数据库故障切换 | [高可用实验](../ha.zh-CN.md) | 独立管控层，不发布宿主机端口，也不提供执行节点 |

每台机器只选一种安装方式。源码部署时，服务端与客户端检出同一版本，命令均在仓库根目录执行。建议使用独立的 Ubuntu 24.04 x86-64 主机，具备 systemd、sudo 权限和外网访问能力，预留 4 核、8 GiB 内存和 40 GiB 可用磁盘。gVisor 无需 KVM。确认下方输出含 cpu、memory 和 pids。从源码启动 Compose 时先准备 Docker Engine 和 Compose v2.40 及以上版本。

```bash
cat /sys/fs/cgroup/cgroup.controllers
```

下方两种源码安装都会准备[签名发布机](../distribution.zh-CN.md#单机)，每台 Worker 默认按需加载镜像。安装前先检查[主机要求](../distribution.zh-CN.md#宿主机与磁盘检查)。

## A. Compose 与宿主机 Worker

以下源码构建仅供开发使用，请在独立主机上操作。使用本地镜像标签从当前源码构建。[服务栈](../../compose.yaml) 包含监控组件。验证脚本依赖 Bash、curl 和 jq。init-config 与 init-artifacts 完成初始化后正常退出。

```bash
export OPENSANDBOX_IMAGE=opensandbox:local
docker compose up -d --build --wait
docker compose ps -a
bash tests/compose.sh
docker compose exec api opensandbox admin
```

在同一主机另开终端执行下方命令并保持运行。Worker 需要 root 权限管理 cgroup 和挂载。停止 Compose 前先按 Ctrl+C 停止 Worker。升级、重启主机或修改对象存储配置后重新执行该命令。

```bash
sudo bash install.sh compose-worker
```

端口、自动生成的凭据、监控和升级步骤见 [Compose 指南](../compose.zh-CN.md)。不要向 API 容器挂载 Docker 套接字。

如需直接使用 Docker Hub 发行镜像，请查看 [Compose 快速入门](../quickstart.zh-CN.md)。

## B. 原生安装

[安装脚本](../../install.sh) 安装系统包，构建 Rust 程序和沙箱根文件系统，启动服务后执行诊断和 SDK 冒烟测试。保留安装目录并限制 .state 目录访问权限。变更后可单独重跑冒烟测试。

```bash
sudo bash install.sh
sudo ./opensandbox status
sudo ./opensandbox admin
# 变更后复验
sudo ./opensandbox doctor
sudo ./opensandbox smoke
```

## 安全访问与验证

保留回环地址监听。远程部署时在笔记本上建立隧道，再打开完整的一次性管理链接。首次使用时[初始化工作区](../quickstart.zh-CN.md#从本机访问控制台)并保存工作区 API Key。不要将链接写入日志。共享访问使用带身份认证的 HTTPS 反向代理。接收不可信任务前先限制[出站访问](../networking.zh-CN.md)。

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18789:127.0.0.1:18789 user@host
```

另开终端依次检查两个端点。controlz 失败时检查 API、PostgreSQL 和 Redis。仅 readyz 失败时检查 Worker 启动日志和心跳。Compose 等待的是 controlz，API 健康时仍可能没有可用 Worker。

```bash
curl -fsS http://127.0.0.1:18789/controlz
curl -fsS http://127.0.0.1:18789/readyz
```

使用初始化时的密钥，或在 **API Keys** 创建工作区密钥，授予元数据读取、生命周期、命令和文件权限。不要绑定到已有沙箱。客户端使用 Bash 和 Node.js 22 及以上版本执行以下命令。

```bash
npm ci --prefix tests --ignore-scripts
(
  export OPENSANDBOX_URL=http://127.0.0.1:18789
  read -rsp 'Workspace API key: ' E2B_API_KEY && echo
  export E2B_API_KEY
  node tests/quickstart.mjs
)
```

预期输出 **count=3**。[E2B 测试](../../tests/quickstart.mjs) 检查文件、命令退出码及暂停重连后的 JavaScript 状态。遇到 401 或 403 时，按[快速开始](../quickstart.zh-CN.md)核对密钥权限与 SDK 两个端点。

## 原生部署增加 Worker

1. 执行 `sudo ./opensandbox admin` 打开私有管理链接。准备可信主机，确保 SSH 密码登录可达，账号具有 root 或 sudo 权限。先核对目标主机身份，[接入脚本](../../deploy/worker-ssh.sh) 首次连接会接受新主机密钥。
2. 在管理台选择目标资源池，填写主机 IP、SSH 端口、用户名和密码。允许 SSH 转发。接入流程安装受限密钥，并由 systemd 管理 Worker 和依赖服务的通信隧道。数据库端口保持私有。
3. 核对新节点心跳、资源池和容量。创建测试沙箱，确认实际落在新节点后再判定验证通过。已有节点也能让 readyz 通过。扩容前阅读[调度策略](../scheduling.zh-CN.md)和 [mTLS 轮换](../platform.zh-CN.md)。

## 生产发布边界

- 暂停写入，一并备份 PostgreSQL、状态目录、对象存储凭据和对象数据。升级前演练恢复。单机数据卷无法独立应对整机丢失。
- 先在一个资源池试运行。预留容量，在兼容的 Worker 上使用共享存储和同一份受保护的恢复密钥，验证排空与恢复。挂载本地卷或依赖节点本地输入的会话无法迁移。共享卷要求目标节点已挂载同一 JuiceFS。选定检查点之后的工作可能丢失。
- 在发布机[迁移旧镜像和已授权应用包](../distribution.zh-CN.md#升级已有资源池)。先在一台 Worker 验证共享域、签名、首条命令和会话恢复，再扩大部署。
- 核对指标和告警送达情况，重跑 SDK 测试。遇到异常停止扩大范围。[高可用实验](../ha.zh-CN.md)仅验证单机容器切换。要验证跨主机恢复，须另做[物理机演练](../../tests/release/README.zh-CN.md)。需要评估并发负载时，可另跑[压力测试](../endurance.zh-CN.md)。
