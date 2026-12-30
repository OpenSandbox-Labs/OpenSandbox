# 快速入门

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](quickstart.md)

| 你的情况 | 从这里开始 |
| --- | --- |
| 已有服务 | 用网关地址和工作区 API Key [运行 SDK 示例](#运行-sdk-示例) |
| 首次安装 | 推荐下面的 **Docker Compose 发行版**，无需源码 |
| 修改服务端 | 在独立主机上[从源码构建](compose.zh-CN.md#从源码构建) |

## 使用 Docker Compose 启动控制面

下面的命令安装已发布的 v2.0.0。要体验自动启用[签名镜像分发](distribution.zh-CN.md)的主干，请[从源码构建](compose.zh-CN.md)。

在 **Ubuntu 24.04 x86-64 专用服务器**上执行。预留 4 核、8 GiB 内存、40 GiB 磁盘，准备 sudo、curl、外网、systemd 和 cgroup v2（cpu、memory、pids）。

```bash
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v2.0.0/deploy/install-release.sh | sudo bash -s -- install v2.0.0
```

安装器会补齐 Docker 和 Compose。网关和控制台共用 `http://127.0.0.1:18789`。

## 启动宿主机 Worker

gVisor Worker 自动启动。看到 **`OpenSandbox v2.0.0 ready`** 即可继续，首装已创建并删除一个 Python 沙箱。

<details>
<summary>没看到 ready？在服务器上检查 Worker 和 API</summary>

先确认安装器已通过 Worker 包的 SHA-256 校验并拉取同版本 API 镜像。

```bash
sudo systemctl is-active opensandbox-compose-worker.service
curl -fsS http://127.0.0.1:18790/readyz
curl -fsS http://127.0.0.1:18789/readyz
```

预期依次为 `active`、`status` 为 `ready`、`workers` 至少为 1。失败时[查看日志](#日常操作与排障)。

</details>

## 从本机访问控制台

在**本机**建立 SSH 隧道，替换 `user@server` 并保持终端开启。浏览器和 SDK 都在服务器上时跳过。

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18789:127.0.0.1:18789 user@server
```

在**服务器**生成一次性管理链接。

```bash
sudo opensandbox-release admin
```

用**本机浏览器**在 60 秒内打开完整链接，保留 `#login=` 后的内容。过期可重新生成，切勿分享。

首次填写所有者邮箱和工作区名称，点击 **创建工作区并生成凭据**。已有业务账号时跳过。**凭据只显示一次，请立即保存。**

- 工作区 API Key（`e2b_` 开头）供 SDK 使用。
- 管理员令牌（`ops_` 开头）用于登录运维中心。

## 运行 SDK 示例

在**本机**空目录中用 Bash、curl、npm 和 Node.js 22.19+ 执行。使用团队服务时，替换下方 `OPENSANDBOX_URL` 的值，如 `https://sandbox.example.com`，不带路径或末尾斜线。SSH 隧道沿用默认值。

<details>
<summary>还没有工作区 API Key？</summary>

请工作区所有者在 **API Keys → 创建 API Key → 工作区内指定权限** 勾选查看元数据、管理生命周期、执行命令和代码、读写文件。示例要新建沙箱，不能限定到已有沙箱。

</details>

```bash
npm install --prefix . --ignore-scripts --save-exact @e2b/code-interpreter@2.9.1 e2b@2.68.0
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v2.0.0/tests/quickstart.mjs -o quickstart.mjs
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp '工作区 API Key：' E2B_API_KEY && echo
E2B_API_KEY="$E2B_API_KEY" node quickstart.mjs
unset E2B_API_KEY
```

**`count=3`** 且脚本正常退出表示成功。[示例](../tests/quickstart.mjs)统计文件行数，暂停重连后核对文件与 JavaScript 变量，再释放沙箱。官网 Playground 只在浏览器内运行。

## 日常操作与排障

要改端口、外部存储或 Worker 开关，先核对[配置文件和生效方式](configuration/host.zh-CN.md#改哪个文件)。

- 本机连不上，检查 SSH 隧道和网关地址。401 或 403 先核对工作区密钥、有效期和权限。
- 服务未就绪，在服务器上[排查 API 和 Worker](troubleshooting/README.zh-CN.md)，查看版本和日志。

```bash
sudo opensandbox-release check
sudo journalctl -u opensandbox-compose-worker.service -n 100 --no-pager
```

<details>
<summary>通过 SSH 增加 Worker</summary>

核验新主机身份并允许 SSH 转发。在原服务器上替换 IP 和用户名，使用 root 或 sudo 账号，按提示输入密码。可追加端口和资源池。

```bash
sudo opensandbox-release worker-add 192.0.2.10 ubuntu
```

</details>

切换版本前排空任务并[备份数据](compose.zh-CN.md#数据与调优)。`sudo opensandbox-release upgrade` 升至最新版，也可追加更高版本标签。`sudo opensandbox-release rollback` 只能切回上一个已安装版本，数据保留现状。

[内置模板](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/market.html) · [迁移已有镜像](distribution.zh-CN.md#升级已有资源池) · [各版本 SDK 兼容范围](../protocol-support.json)
