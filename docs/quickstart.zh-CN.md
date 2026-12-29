# 快速入门

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](quickstart.md)

**推荐使用 Docker Compose 部署。** Compose 启动 API、用户控制台、管理控制台、PostgreSQL、Redis、MinIO 和监控组件。同一台 Linux 主机上的 gVisor Worker 负责执行沙箱任务。

准备独立的 Ubuntu 24.04 x86-64 服务器，启用 systemd 和 cgroup v2（cpu、memory、pids），具备 sudo 权限、curl 和外网访问能力。预留 4 核、8 GiB 内存和 40 GiB 可用磁盘。

## 使用 Docker Compose 启动控制面

在服务器上执行一次。安装程序会补齐 Docker 和 Compose 依赖，按 SHA-256 校验 Worker 发行包并拉取同版本 API 镜像。

```bash
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v2.0.0/deploy/install-release.sh | sudo bash -s -- install v2.0.0
```

## 启动宿主机 Worker

安装程序自动启动 Worker 并等待就绪。确认服务处于 active 状态，至少有一个 Worker 在线。

```bash
sudo systemctl is-active opensandbox-compose-worker.service
curl -fsS http://127.0.0.1:18790/readyz
curl -fsS http://127.0.0.1:18789/readyz
```

## 从本机访问控制台

如果浏览器和服务在同一台机器上，可以跳过 SSH 隧道命令。否则请在本机执行以下命令，将 `user@server` 换成服务器的 SSH 登录地址，保持终端开启。

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18789:127.0.0.1:18789 user@server
```

在服务器上生成私有管理链接。

```bash
sudo opensandbox-release admin
```

在浏览器打开完整链接，保留 # 后的内容。首次安装时填写工作区所有者邮箱和工作区名称。离开页面前保存仅显示一次的两份凭据。管理员令牌用于登录运维中心，工作区 API Key 用于 SDK。已有业务账号的环境跳过初始化。

发行版提供的模板包括 `python`（Python 3.12）、`node`（Node.js 22）、`java`（OpenJDK 21）、`go`（Go 1.22）和 `browser`（Chromium）。官网 Playground 在本地浏览器中运行 JavaScript。请用下方 SDK 示例验证实际部署的服务。

## 运行 SDK 示例

使用初始化时的工作区密钥，或在 **API Keys** 中创建具备元数据读取、生命周期管理、执行和文件读写权限的工作区密钥。在本机空目录中使用 curl、Bash 和 Node.js 22.19 或更高版本执行。

```bash
npm install --prefix . --ignore-scripts --save-exact @e2b/code-interpreter@2.9.1 e2b@2.68.0
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v2.0.0/tests/quickstart.mjs -o quickstart.mjs
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp '工作区 API Key：' E2B_API_KEY && echo
E2B_API_KEY="$E2B_API_KEY" node quickstart.mjs
unset E2B_API_KEY
```

[示例脚本](../tests/quickstart.mjs) 写入三行数据，通过 Shell 统计行数，在解释器里保存一个数值。暂停并重新连接后，脚本对比文件结果和解释器变量，输出 `count=3`，最后释放沙箱。[兼容性矩阵](../protocol-support.json)的验收基线为 `@e2b/code-interpreter@2.8.3` 和 `e2b@2.55.0`。上面的示例使用较新版客户端，只检查所列流程。

## 日常操作与排障

[签名镜像分发](distribution.zh-CN.md)默认关闭。需要跨模板复用内容相同的只读镜像文件时，先跑通 SDK 示例，再配置发布节点并检查 Worker 的 Linux 能力。客户端继续使用原模板 ID。

检查当前版本和最新版本，查看 Worker 日志。

```bash
sudo opensandbox-release check
sudo journalctl -u opensandbox-compose-worker.service -n 100 --no-pager
```

扩容前核对可信主机身份并允许 SSH 转发。替换 IP 和用户名，使用 root 或具备 sudo 权限的账号，按提示输入密码。末尾可追加端口和资源池。

```bash
sudo opensandbox-release worker-add 192.0.2.10 ubuntu
```

排空负载并备份数据后，运行 `sudo opensandbox-release upgrade` 升至最新版，也可在末尾指定更高版本标签。需要切回上一个已安装版本时运行 `sudo opensandbox-release rollback`。回滚程序会保留当前数据。存储与源码构建见 [Compose 指南](compose.zh-CN.md)。
