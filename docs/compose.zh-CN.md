# 部署管控服务

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](compose.md)

首次部署推荐[安装 Docker Compose 发行版](quickstart.zh-CN.md)，它会自动启动 Worker。团队已有服务，直接用网关地址和工作区 API Key [运行 SDK 示例](quickstart.zh-CN.md#运行-sdk-示例)。

下面用源码构建 API，在宿主机前台运行 gVisor Worker。请用独立主机，避免与发行版或原生安装共用端口和数据卷。

**主干未发布**。Compose 使用独立 PostgreSQL 元数据库和 MinIO 桶初始化 JuiceFS，宿主机 Worker 需要 XFS 项目配额和 JuiceFS 挂载。[创建沙箱前检查存储](volumes.zh-CN.md)。

## 从源码构建

**服务器终端 A**，使用 Ubuntu 24.04 x86-64、systemd、cgroup v2 和至少 8 GiB 内存。准备 sudo、外网、Docker Engine、Compose v2.40+、Bash、curl 和 jq。进入干净的仓库根目录，清除旧的 `OPENSANDBOX_IMAGE` 覆盖配置。

```bash
export OPENSANDBOX_IMAGE=opensandbox:local
docker compose up -d --build --wait
docker compose ps
bash tests/compose.sh
```

看到 `Compose checks passed` 表示管控服务、存储和监控通过检查。此时 `workers` 可以为 0。若失败，用 `docker compose ps -a` 找到异常服务，再用 `docker compose logs --tail 80 api pg redis minio` 排查。`init-config` 和 `init-artifacts` 成功后退出属正常。

## 连接服务

**本机终端**，把 `user@host` 换成 SSH 登录地址，保持隧道开启。浏览器和 SDK 都在服务器上时跳过。

```bash
ssh -N -L 18789:127.0.0.1:18789 -L 13000:127.0.0.1:13000 user@host
```

**服务器终端 A**，生成一次性管理链接。

```bash
docker compose exec api opensandbox admin
```

在本机浏览器中，60 秒内打开包含 `#login=` 的完整链接。首次填写所有者邮箱和工作区名称，保存只显示一次的工作区 API Key 和管理员令牌。SDK 用前者，网关地址为 `http://127.0.0.1:18789`。

服务默认只监听回环地址。对外访问使用带认证的 TLS 反向代理。不要分享登录链接，`docker compose exec api opensandbox link` 仅用于演示工作区。

<details>
<summary>查看端口和监控入口</summary>

| 服务 | 默认端口 | 检查方法 |
| --- | ---: | --- |
| API 和控制台 | 18789 | `/controlz` 检查 PostgreSQL 和 Redis，`/readyz` 还要求 Worker 在线 |
| 宿主机 Worker | 18790 | `/readyz` 返回节点和资源池 |
| Grafana | 13000 | 用 `opensandbox-admin` 登录，在私密终端执行 `docker compose exec grafana cat /config/grafana.key` 查看初始密码 |
| Prometheus | 19090 | `/targets` 应有四个正常采集的目标 |
| Alertmanager | 19093 | 用自动生成的 Bearer 令牌向 API 发送告警和恢复事件 |
| 应用和节点 Exporter | 19101、19100 | `/metrics` |
| MinIO S3 | 19000 | `/minio/health/ready` 返回 200，匿名列桶返回 403 |
| PostgreSQL、Redis | 15432、16379 | `docker compose ps` |

</details>

## 运行沙箱

**同一台服务器的终端 B**，在同一源码目录执行并保持运行。Worker 需要 root 权限管理 cgroup 和挂载。禁止向 API 容器挂载 Docker 套接字。

```bash
sudo bash install.sh compose-worker
```

源码安装器会准备[签名发布机](distribution.zh-CN.md#单机)，默认从 MinIO 按需读取缺块。多机可选开启节点互传。签名私钥与 Worker 状态分开保管。

**回到终端 A**，等待 Worker 构建并注册。

```bash
curl -fsS http://127.0.0.1:18789/readyz
```

`workers` 至少为 1 时，在本机[运行 SDK 示例](quickstart.zh-CN.md#运行-sdk-示例)，确认输出 `count=3`。若 `/controlz` 正常但 `/readyz` 失败，先查终端 B 的[启动日志](troubleshooting/README.zh-CN.md)。

停止时先在终端 B 按 Ctrl+C，再在终端 A 执行 `docker compose down`。**加 `-v` 会销毁数据卷。** 主机重启或升级后重新启动前台 Worker。

## 制品存储

Compose 启动单个 MinIO，使用按摘要固定的 [pgsty 构建](https://hub.docker.com/r/pgsty/minio)和私有桶 `opensandbox`。容器替换后数据保留，主机故障时没有副本可接管。

- **改端口**时，源码部署在启动前于 `.env` 设置 `OPENSANDBOX_ARTIFACT_PORT`。Worker 启动时从 API 复制 `OPENSANDBOX_ARTIFACT_ENDPOINT`（默认 `http://127.0.0.1:19000`）、`OPENSANDBOX_ARTIFACT_BUCKET` 和凭据。更新后重启 Worker。
- **隔离凭据**。`artifact-access` 和 `artifact-secret` 可列桶、读取桶位置、读写和删除对象，严禁传入沙箱。根密码单独保存在 `artifact-config` 卷。

### 存储布局与恢复

| 对象前缀 | 内容 |
| --- | --- |
| `checkpoints/<session>/<generation>/` | 深度暂停时上传的工作盘、可选内存和清单 |
| `snapshots/<id>/` | 用于创建新沙箱的命名快照，旧的本地快照不会自动补传 |
| `blocks/v1/` | [增量检查点与快照](incremental.zh-CN.md)的加密块 |
| `distribution/v2/<scope>/` | [签名镜像分发](distribution.zh-CN.md)的清单、ComposeFS 元数据、EROFS 包和校验树 |

浅暂停保留本机进程。深度暂停在上传后才提交状态，缓存未命中时按摘要校验。恢复内存需要兼容的 gVisor、原密钥环和可访问的存储。原生安装默认用本地存储。

[导入 Docker 或 OCI 镜像](docker-images.zh-CN.md)后，发布机将其转换成签名镜像。签名分发只在同一工作区或管理员批准的公共范围内共享只读内容。工作盘和挂载卷独立，检查点回收不会删除镜像。

<details>
<summary>在一次性环境中验证远程恢复</summary>

启动 Compose 和 Worker 前，设置非默认 API 端口和以 `osci` 开头的唯一 `COMPOSE_PROJECT_NAME`。执行 `npm ci --prefix tests --ignore-scripts`，再以 Worker 所属用户运行 `node tests/compose-artifacts.mjs`。测试会删除自己创建的本地缓存，验证能否从存储桶恢复。

</details>

## 数据与调优

升级前排空任务并停止写入，一起备份 PostgreSQL、命名卷（包括 `state`、`artifact-data` 和 `artifact-config`）、Worker 状态和密钥环。管控服务和 Worker 使用同一版本。先[迁移旧镜像](distribution.zh-CN.md#升级已有资源池)并验证恢复，再清理旧来源。

| 部署方式 | 工作目录 | [配置](reference/README.zh-CN.md) | Worker 状态 |
| --- | --- | --- | --- |
| 发行版 | `/opt/opensandbox/current` | `/etc/opensandbox/opensandbox.env` | `/var/lib/opensandbox/compose-worker` |
| 源码 | 仓库根目录 | `.env` | `.state/compose-worker` |

<details>
<summary>数据库和监控默认值</summary>

- PostgreSQL 上限 2 GiB，100 个连接，共享缓冲区 256 MiB，每个排序或哈希操作 4 MiB，维护内存 64 MiB。有效缓存大小 768 MiB 仅供规划器估算。调大参数前按并发计算内存预算。
- Redis 上限 512 MiB，数据上限 256 MiB，AOF 每秒同步。达到上限时拒绝新写入，保留现有键。
- Prometheus 数据块最多保留 15 天或 5 GB，需为 WAL 和活跃数据另留空间。Grafana 预置运行时、容量和租户仪表盘。

</details>

### 原生 Worker

通过 SSH 注册前，在管控服务和源 Worker 的私有状态目录配置相同的桶凭据，使用同一端点和桶。先启动源 Worker 发布内置镜像。端点可用 HTTPS，或用带端口的 `127.0.0.1` HTTP 地址经 SSH 反向转发到 Worker 回环端口 39000。

注册包包含服务凭据和验签公钥，签名私钥留在发布机。有对象存储时，远端 Worker 默认用 `lazy` 按需取块。没有对象存储时，注册包携带内置镜像完整签名包，使用 `local` 模式。限制安装目录访问权限。

## 自动发布

[CI](../.github/workflows/ci.yml)检查文档、协议、Rust 测试和 Compose 服务。拉取请求与正式发布还会安装 Worker 并运行 Agent 示例。[多机镜像分发测试](../tests/distribution/README.zh-CN.md)需单独执行。

维护者在 Actions 设置 `DOCKERHUB_USERNAME` 和 `DOCKERHUB_TOKEN`，使用可写入 `opensandboxlabs/opensandbox` 的 Docker ID 和读写令牌。发布 GitHub Release（如 `v2.0.0`）时推送已测试的 Linux amd64 镜像，标签为 `v2.0.0` 和 `2.0.0`。只有非预发布版本更新 `latest`。拉取请求不会发布。
