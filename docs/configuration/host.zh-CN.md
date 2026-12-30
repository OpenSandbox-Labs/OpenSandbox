# 主机与部署配置

[配置索引](README.zh-CN.md) · [English](host.md)

## 改哪个文件

| 部署方式 | 修改位置 | 如何生效 |
| --- | --- | --- |
| [Compose 发行版](../quickstart.zh-CN.md) | `/etc/opensandbox/opensandbox.env`，每行一个 `NAME=value`，仅 root 可写 | 改端口或镜像加载模式，按下方示例重新应用当前版本。只改其他本机 Worker 设置时运行 `sudo systemctl restart opensandbox-compose-worker.service` |
| [源码 Compose](../compose.zh-CN.md) | 仓库根目录的 `.env`。优先级从高到低为已导出的环境变量、`.env`、[compose.yaml](../../compose.yaml) 默认值 | 在仓库根目录运行 `docker compose config -q && docker compose up -d --wait`。端口或存储变更后重启 Worker |
| 源码 Compose 的 Worker | 通过启动命令传入，宿主进程不读取仓库 `.env` | 按 Ctrl+C 停止后重启，例如 `sudo env OPENSANDBOX_IMAGE_IMPORT=0 bash install.sh compose-worker` |
| [原生部署](../deployment/README.zh-CN.md)（手动启动） | `.state/local` 只接受 [启动脚本](../../opensandbox) 列出的端口、地域及监控开关，文件值覆盖同名环境变量 | 修改前 `sudo ./opensandbox stop`，修改后 `sudo ./opensandbox up`，用 `sudo ./opensandbox doctor` 检查 |

发行版的 `/opt/opensandbox/current/.env` 由[安装器](../../deploy/install-release.sh)管理。容器只接收 Compose 显式传入的变量。[宿主机 Worker](../../deploy/compose/worker.sh) 启动时从 API 容器读取 API、Worker、PostgreSQL 和 Redis 端口，以及制品端点和桶名，覆盖本机同名设置。

## 端口与健康检查

默认监听 `127.0.0.1`。Compose 将 `OPENSANDBOX_TLS_PORT` 固定为 `0`。客户端只连 API，远程访问用 SSH 隧道或带认证的 HTTPS 反向代理。

| 服务 | Compose 变量 | 默认端口 | 检查 |
| --- | --- | ---: | --- |
| API 和控制台 | `OPENSANDBOX_PORT` | 18789 | `/controlz` 检查 PostgreSQL 和 Redis，`/readyz` 还要求至少一个 Worker 在线 |
| 本机 Worker | `OPENSANDBOX_WORKER_PORT` | 18790 | `/readyz` 返回 `node` 和 `pool`，可确认本机已注册 |
| PostgreSQL | `OPENSANDBOX_PG_PORT` | 15432 | API 的 `/controlz` 中 `postgres` 为 `up` |
| Redis | `OPENSANDBOX_REDIS_PORT` | 16379 | API 的 `/controlz` 中 `redis` 为 `up` |
| MinIO | `OPENSANDBOX_ARTIFACT_PORT` | 19000 | `/minio/health/ready` 返回 200 |
| Grafana | `OPENSANDBOX_GRAFANA_PORT` | 13000 | `/api/health` 中 `database` 为 `ok` |
| Prometheus | `OPENSANDBOX_PROMETHEUS_PORT` | 19090 | `/targets` |
| Alertmanager | `OPENSANDBOX_ALERTMANAGER_PORT` | 19093 | Prometheus 的 `/targets` 中 `alertmanager` 为 `UP` |
| 应用 Exporter | `OPENSANDBOX_EXPORTER_PORT` | 19101 | `/metrics` |
| 节点 Exporter | `OPENSANDBOX_NODE_EXPORTER_PORT` | 19100 | `/metrics` |

源码部署时可用 `docker compose exec -T api printenv OPENSANDBOX_PORT` 查看 API 实际端口。只查询所需字段，避免输出完整环境。

## 修改发行版的 Grafana 端口

以下示例适用于默认单机部署。确认 13001 空闲，排空任务后执行命令。在编辑器中添加或替换 `OPENSANDBOX_GRAFANA_PORT=13001` 并保存。重新应用当前版本会重启本机 Worker。

```bash
(
  set -eu
  release=$(sudo readlink /opt/opensandbox/current)
  sudoedit /etc/opensandbox/opensandbox.env
  sudo opensandbox-release install "${release##*/}"
  curl -fsS --retry 10 --retry-connrefused --retry-delay 2 http://127.0.0.1:13001/api/health
  curl -fsS http://127.0.0.1:18790/readyz
  curl -fsS http://127.0.0.1:18789/readyz
)
```

检查 `database` 为 `ok`、`node` 为本机节点名、`workers` 至少为 1。恢复默认值时删除该行，重复上述步骤，改查 13000 端口。

## 存储与外部依赖

| 目标 | 配置与限制 |
| --- | --- |
| 找到状态文件 | Compose 的 `state` 卷挂到 API 的 `/state`。Worker 状态目录 `OPENSANDBOX_STATE` 在发行版默认为 `/var/lib/opensandbox/compose-worker`，源码 Compose 默认为 `.state/compose-worker`。备份时一并保留[数据库、密钥卷和制品数据](../compose.zh-CN.md) |
| [配置存储卷](../volumes.zh-CN.md) · 主干未发布 | `OPENSANDBOX_XFS_ROOT` 指定本地卷根目录，`OPENSANDBOX_JUICEFS_ROOT` 指定共享卷根目录。在每台 Worker 检查两处挂载。 |
| 调整制品地址 | 标准 Compose 用 `OPENSANDBOX_ARTIFACT_PORT` 拼出 `OPENSANDBOX_ARTIFACT_ENDPOINT`，默认 `http://127.0.0.1:19000`。`OPENSANDBOX_ARTIFACT_BUCKET` 固定为 `opensandbox`。直接在环境文件中改端点或桶名无效 |
| 浏览器直传镜像 | `OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT` 默认沿用内部地址。远程浏览器需要可达的 HTTPS 根地址和 [MinIO CORS 配置](../docker-images.zh-CN.md)。这里只改变分片上传地址 |
| 自管 PostgreSQL、Redis | 自定义部署中，各进程优先读取 `OPENSANDBOX_DATABASE_URL`、`OPENSANDBOX_REDIS_URL`，其次读 `OPENSANDBOX_CONFIG_DIR` 下的 `database-url`、`redis-url` 文件。未指定目录时读状态目录。普通模式缺文件时回退到本机端口，[无状态 API](../ha.zh-CN.md) 要求提供地址。标准 Compose 未透传这些 URL |

## 登录与邮件设置

| 目标 | 操作与验证 |
| --- | --- |
| 登录运维中心 | 发行版运行 `sudo opensandbox-release admin`，源码 Compose 运行 `docker compose exec api opensandbox admin`。在私密终端生成链接，用浏览器打开并完成初始化 |
| 访问工作区 | 在 **API Keys** 创建工作区密钥。客户端用 `E2B_API_KEY` 或 HTTP 请求头 `X-API-Key`，按[快速入门](../quickstart.zh-CN.md)验证。管理员令牌只用于运维中心 |
| 启用邮箱验证码 | 默认未配置。平台管理员进入 **运维中心 → 邮件服务 → 配置发件邮箱**，填写 Gmail 地址和 16 位 Google 应用专用密码。允许 API 通过 TLS 访问 `smtp.gmail.com:465`。点 **验证并保存** 后立即生效，再点 **发送测试邮件** 并在发件邮箱查收 |

## Worker 常用开关

| 变量 | 默认 | 设置方法与影响 |
| --- | --- | --- |
| `OPENSANDBOX_DISTRIBUTION_MODE` | `lazy`（单机和多机） | [按需加载](../lazy.zh-CN.md)需要 NBD 和 dm-clone。显式设置 `local` 可在挂载前备齐整包。无源站的离线接入包使用 `local` |
| `OPENSANDBOX_DISTRIBUTION_DIR` | 源码 `$OPENSANDBOX_STATE/distribution`，发行包 `/var/lib/opensandbox/distribution` | 使用 Worker 用户所有的绝对路径。两种模式都要为完整包[预留空间](../distribution.zh-CN.md#宿主机与磁盘检查) |
| `OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY` | `/etc/opensandbox/distribution.pub` | 打包接入的 Worker 使用 `/opt/opensandbox-worker/.state/distribution.pub`，配置 `OPENSANDBOX_REMOTE_WORKER=1`，只验签 |
| `OPENSANDBOX_DISTRIBUTION_SIGNING_KEY` | `/etc/opensandbox/distribution.key` | 仅[发布机](../distribution.zh-CN.md#单机)保留 Ed25519 私钥。指定绝对路径，权限 `0600` |
| `OPENSANDBOX_REGISTRIES` | `docker.io,ghcr.io` | API 和 Worker 使用相同的逗号分隔主机列表。[镜像导入策略](../docker-images.zh-CN.md)按工作区、全局、环境默认值的顺序取值。查 `GET /template-imports` |
| `OPENSANDBOX_IMAGE_IMPORT` | 发布机默认开 | `0` 让本节点停止领取镜像导入任务 |
| `OPENSANDBOX_TRANSPARENT`、`OPENSANDBOX_UPLINK` | 关、未设置 | `1` 和出口网卡名启用[透明 IPv4 网络](../networking.zh-CN.md)。使用该网络的沙箱不支持内存恢复 |
| `OPENSANDBOX_RECOVERY_KEY_FILE` | 未设置 | 同一恢复池的 Worker 用绝对路径指向内容相同的私有密钥文件，需[共享制品存储](../platform.zh-CN.md) |
| `OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS` | 关 | 至少 30 秒。仅为具备共享恢复密钥的可迁移会话采集恢复点，繁忙时推迟 |
| `OPENSANDBOX_ARCHIVE_AFTER_SECONDS` | 关 | 正整数。暂停达到该秒数后，先验证远端检查点可恢复，再清理本地缓存 |
| `OPENSANDBOX_INCREMENTAL` | 关 | `1` 对新写入的 v4 检查点启用[增量上传](../incremental.zh-CN.md)。先升级全部恢复节点 |
| `OPENSANDBOX_LAZY_RESTORE` | 开 | `0` 关闭后台读页。仅有独立页文件的检查点支持后台恢复 |
