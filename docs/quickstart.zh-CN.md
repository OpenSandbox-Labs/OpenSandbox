# 快速入门

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](quickstart.md)

控制台和内置手册支持简体中文与英文。浏览器语言为中文时默认显示简体中文，其他语言默认显示英文。手动切换后以所选语言为准。

本教程在 Ubuntu 上启动沙箱服务，然后从本机通过 E2B JavaScript SDK 写文件、执行命令、暂停和恢复沙箱。客户端和服务端也可以运行在同一台机器上。

## 运行时能力

通过 E2B SDK 操作 gVisor 沙箱。重复任务可以预热 OCI 模板和空白实例。运行时，Worker 按负载调整 CPU 和内存，空闲时可冻结进程或保存加密检查点，恢复后继续使用原有文件和变量。出站代理按规则注入凭证。Compose 使用 MinIO 保存模板和快照。

[启动实测](../tests/builds.mjs)在同一台 Linux 主机上对比了两次运行。启用 MinIO 时，按需创建为 **406 ms**，命中预热池为 **109 ms**。使用本地存储时分别为 **675 ms** 和 **238 ms**。计时从客户端发起创建请求到收到响应，不含预热准备和首条命令。每种配置各测一次，仅供参考。

[路线图](../README.zh-CN.md#路线图)

## 安装服务

准备一台全新的 Ubuntu 24.04 x86-64 服务器，启用 systemd 和 cgroup v2，确保可以访问公网并使用 sudo。建议预留 4 核 CPU、8 GiB 内存和 40 GiB 可用磁盘。执行 `cat /sys/fs/cgroup/cgroup.controllers`，确认输出包含 `cpu`、`memory` 和 `pids`。

```bash
sudo apt-get update
sudo apt-get install -y git
git clone https://github.com/OpenSandbox-Labs/OpenSandbox.git
cd OpenSandbox
sudo bash install.sh
```

[安装脚本](../install.sh) 会安装依赖，构建 Rust 程序和沙箱根文件系统，用 Docker Compose 启动 PostgreSQL 和 Redis，随后启动 API、本机 gVisor Worker 和监控组件。最后会运行[真实 SDK 冒烟测试](../tests/ubuntu-smoke.mjs)。请保留安装目录，妥善保护其中存放密钥的 `.state/` 目录。

```bash
sudo ./opensandbox doctor
curl -fsS http://127.0.0.1:18789/readyz
```

就绪接口应返回 `status=ready`，PostgreSQL 和 Redis 状态均为 `up`，且至少有一个 Worker 在线。

## 从本机访问控制台

如果浏览器和服务在同一台机器上，可以跳过这一步。否则请在本机执行以下命令，将 `user@server` 换成服务器的 SSH 登录地址，保持终端开启。

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18789:127.0.0.1:18789 user@server
```

回到服务器的安装目录，生成工作区登录链接。

```bash
sudo ./opensandbox link
```

将完整链接复制到本机浏览器打开，保留 `#` 后的内容。链接失效后可重新生成。需要访问运维控制台时，在服务器执行 `sudo ./opensandbox admin`。建议保留本机监听设置，请勿分享登录链接。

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

在服务器的安装目录执行以下命令。

| 命令 | 用途 |
| --- | --- |
| `sudo ./opensandbox status` | 查看进程和服务状态。 |
| `sudo ./opensandbox smoke` | 使用安装时生成的本地凭据重新运行 SDK 冒烟测试。 |
| `sudo ./opensandbox monitor status` | 检查监控组件。 |
| `sudo ./opensandbox stop` | 停止平台及其托管的数据库容器。 |
| `sudo ./opensandbox up` | 沿用已有状态重新构建并启动服务。 |

控制台无法打开时，先在服务器请求 `/readyz`，再从本机请求。如果只有本机失败，检查 SSH 隧道和端口占用。SDK 返回 401 或 403 时，检查密钥所属工作区、权限和两个 SDK 地址。在独立测试机上可用 `sudo ./opensandbox test` 执行完整回归，分阶段日志保存在 `.cache/runs/`。

运行入口为 `./opensandbox`，环境变量前缀为 `OPENSANDBOX_*`，可选的 Rust 命令行工具名为 `opensandboxctl`。采用这套命名时请使用全新安装。旧部署状态、加密检查点和自定义服务单元不会自动迁移。
