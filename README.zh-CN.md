<a href="https://opensandbox-labs.github.io/OpenSandbox/"><img src="web/opensandbox.svg" alt="OpenSandbox" width="72"></a>

# OpenSandbox

[English](README.md) · 简体中文 · [快速入门](docs/quickstart.zh-CN.md) · [官网](https://opensandbox-labs.github.io/OpenSandbox/) · [SDK 兼容性](protocol-support.json)

OpenSandbox 是面向 AI 智能体的自部署沙箱平台。每个会话都在 gVisor 中执行命令和代码，拥有独立工作目录。智能体可以暂停沙箱，稍后通过同一个沙箱 ID 接着工作。管控服务和 Worker 均使用 Rust 编写。

一台 Ubuntu 服务器即可运行。默认安装方式在本机运行 gVisor，使用 Docker Compose 启动 PostgreSQL 和 Redis，无需 KVM 或 Kubernetes 集群。

## Docker Compose

在安装了 Docker Engine 和 Compose v2 的 x86-64 Linux 主机上，从仓库根目录执行以下命令，启动 API、用户和管理控制台、PostgreSQL、Redis、两个 Exporter、Prometheus、Alertmanager 和 Grafana。Worker 独立运行，控制面容器无需特权。

```bash
docker compose up -d --wait
docker compose exec api opensandbox link
docker compose exec api opensandbox admin
```

默认镜像为 `opensandboxlabs/opensandbox:v0.1`。如需试用未发布的变更，请先[从源码构建](docs/compose.md#build-from-source)。要执行沙箱，请在同一台 Ubuntu 24.04 主机另开终端运行 `sudo bash install.sh compose-worker`。监控、参数和升级步骤见 [Compose 指南](docs/compose.md)。同一台主机请选择一种安装方式。

## 快速入门

准备一台启用 cgroup v2、可访问公网的全新 Ubuntu 24.04 服务器。建议使用 x86-64、4 核 CPU、8 GiB 内存和 40 GiB 可用磁盘。安装脚本以 root 身份安装依赖、编译运行时、启动服务并执行冒烟测试。

```bash
git clone https://github.com/OpenSandbox-Labs/OpenSandbox.git
cd OpenSandbox
sudo bash install.sh
sudo ./opensandbox link
```

打开最后一条命令输出的一次性链接。使用远程服务器时，先在本机[建立 SSH 隧道](docs/quickstart.zh-CN.md#从本机访问控制台)。运行 `sudo ./opensandbox admin` 可单独生成管理员链接。请妥善保管这两类链接。

## 使用 E2B SDK 执行任务

在控制台[创建工作区 API Key](docs/quickstart.zh-CN.md#运行-sdk-示例)，随后在客户端的仓库根目录安装锁定版本的 SDK。示例会写入文件、执行 Shell 命令并在 JavaScript 解释器中保存变量。暂停后，脚本通过原 ID 重新连接，核对文件内容和变量值。

```bash
npm ci --prefix tests --ignore-scripts
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp '工作区 API Key：' E2B_API_KEY && echo
export E2B_API_KEY
node tests/quickstart.mjs
unset E2B_API_KEY
```

预期输出为 `count=3`。[示例脚本](tests/quickstart.mjs) 会在 `finally` 中释放沙箱。具体支持范围和限制请查阅 [E2B 兼容性矩阵](protocol-support.json)。

## 功能

| 模块 | 能力 |
| --- | --- |
| 任务执行 | 执行命令、使用终端、读写文件，在同一解释器上下文中多次运行代码。 |
| 会话管理 | 设置超时、暂停与重连、创建快照、挂载存储卷。 |
| 计算资源 | 提前分发模板制品，预热空白实例，在配置范围内调整 CPU 和内存。 |
| 网络访问 | 控制 HTTP(S) 出站目标，在 Worker 代理注入请求头，按授权预览沙箱服务端口。 |
| 平台运维 | 管理工作区密钥和配额、纳管节点、查询事件，通过 Prometheus 和 Grafana 监控服务。 |

## 系统架构

```text
E2B SDK / CLI / 控制台
           │
       Rust 网关 ───── PostgreSQL + Redis
           │
      Worker 资源池 ── HTTP(S) 出站代理
           │
      gVisor 沙箱
      只读根目录 + 独立工作盘
```

Worker 启动沙箱时关闭直连外网的能力。支持代理的 HTTP(S) 客户端可通过代理访问获准的目标。默认工作盘采用 tmpfs，删除沙箱前请将需要长期保存的结果写入持久化存储。

## 开发与测试

| 目录 | 内容 |
| --- | --- |
| [src/](src/) | API、调度器、Worker、网络代理和生命周期管理 |
| [guest/](guest/) | 沙箱内部的命令、文件和解释器服务 |
| [client/](client/) | Rust 客户端及 `opensandboxctl` |
| [web/](web/) | 用户控制台、管理员控制台和内置帮助 |
| [deploy/](deploy/) | 节点部署、监控和服务管理 |
| [tests/](tests/) | SDK、浏览器、集成和故障恢复测试 |

执行 `node tests/protocol.mjs` 可离线检查协议契约。完整回归会启动服务并模拟故障，请在已安装平台的独立 Ubuntu 测试机上执行 `sudo ./opensandbox test`。详见[日常操作与排障](docs/quickstart.zh-CN.md#日常操作与排障)。

## 许可证

[MIT + NO CLAUDE (MITNC-1.0)](LICENSE) 对 Anthropic 等特定主体的使用作出限制。第三方组件沿用[各自的许可证](web/THIRD_PARTY.txt)。
