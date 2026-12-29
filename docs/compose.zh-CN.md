# 部署管控服务

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](compose.md)

使用专用 x86-64 Linux 主机，安装 Docker Engine 和 Compose v2.40 或更高版本，至少准备 8 GiB 内存。在与发行版本匹配的检出目录中运行命令。服务使用 Linux 宿主网络，监听回环地址。PostgreSQL、Redis 和 MinIO 仅向回环地址发布端口。请勿在默认端口上同时运行原生安装服务。

按 [发行版快速入门](quickstart.zh-CN.md)完成安装、网页初始化和 SSH 扩容。发行版目录为 `/opt/opensandbox/current`，配置文件为 `/etc/opensandbox/opensandbox.env`，Worker 状态保存在 `/var/lib/opensandbox/compose-worker`。下文源码目录和前台 Worker 命令仅用于源码部署。

## 从源码构建

使用全新检出的代码，先移除旧的 `OPENSANDBOX_IMAGE` 覆盖配置。

```bash
export OPENSANDBOX_IMAGE=opensandbox:local
docker compose up -d --build --wait
docker compose ps
bash tests/compose.sh
```

验证脚本需要 Bash、curl 和 jq。一次性服务 init-config 和 init-artifacts 初始化卷和私有桶后退出。

## 连接服务

运行 `docker compose exec api opensandbox admin` 生成管理员链接，打开管理台完成首次初始化。`docker compose exec api opensandbox link` 生成的是演示工作区的一次性链接。请妥善保管。可从笔记本运行 `ssh -N -L 18789:127.0.0.1:18789 -L 13000:127.0.0.1:13000 user@host` 转发端口。对外访问请使用带认证的 TLS 反向代理。

| 服务 | 回环端口 | 检查方法 |
| --- | ---: | --- |
| API 和控制台 | 18789 | `/controlz` 检查 PostgreSQL 和 Redis，`/readyz` 还要求有在线 Worker。 |
| Grafana | 13000 | 用 `opensandbox-admin` 登录。在安全终端执行 `docker compose exec grafana cat /config/grafana.key` 查看初始密码。 |
| Prometheus | 19090 | 在 `/targets` 检查四个采集目标。 |
| Alertmanager | 19093 | 用自动生成的 Bearer 令牌将告警触发和恢复事件发给 API。 |
| 应用和节点 Exporter | 19101、19100 | `/metrics` |
| MinIO S3 | 19000 | `/minio/health/ready` 返回 200，匿名列桶返回 403。 |
| PostgreSQL、Redis | 15432、16379 | `docker compose ps` |

## 运行沙箱

在同一台 Ubuntu 24.04 主机另开终端以前台方式启动 Worker。安装程序下载依赖、构建本地运行时并启动 gVisor。Worker 需要 root 权限管理 cgroup v2 和文件系统。保持终端打开，停止管控服务前先按 Ctrl+C 停止 Worker。主机重启或升级版本后重新执行命令。

```bash
sudo bash install.sh compose-worker
```

等待 `curl -fsS http://127.0.0.1:18789/readyz` 显示在线 Worker，再按 [SDK 快速入门](quickstart.zh-CN.md#运行-sdk-示例)操作。禁止向 API 暴露 Docker 套接字。

## 制品存储

Compose 为 MinIO 和 mc 使用按摘要固定的 [pgsty 社区构建](https://hub.docker.com/r/pgsty/minio)，启动单个 MinIO 服务并创建私有桶 `opensandbox`。如需修改回环端口，在启动前于 `.env` 设置 `OPENSANDBOX_ARTIFACT_PORT`。API 和宿主 Worker 共用 `OPENSANDBOX_ARTIFACT_ENDPOINT`（默认 `http://127.0.0.1:19000`）及 `OPENSANDBOX_ARTIFACT_BUCKET`。Worker 启动程序从 API 复制配置和生成的 `artifact-access`、`artifact-secret` 文件。修改后重启 Worker。

应用身份可列举桶内容、读取桶位置及读写和删除对象。严禁传入沙箱。根密码保存在独立的 `artifact-config` 卷。停止写入后，将该卷、`artifact-data`、`state` 和 PostgreSQL 一起备份。单机部署在容器替换后保留数据，不提供复制或主机故障接管。

### 存储布局与恢复

[导入 Docker 或 OCI 镜像](docker-images.zh-CN.md)可为模板提供根文件系统。默认安装可以从本地解包的镜像启动。[签名镜像分发](distribution.zh-CN.md)需单独启用，准备发布节点、签名清单和支持所需 Linux 设备与文件系统的 Worker。同一范围内的模板可复用只读 EROFS 包中内容相同的文件。ComposeFS 元数据记录每个镜像的路径和属性。

下列对象前缀各有用途。镜像文件共享不改变工作盘和挂载卷各自的存储方式。

| 对象前缀 | 内容 |
| --- | --- |
| `distribution/v2/<scope>/` | 启用后保存镜像签名清单、ComposeFS 元数据、EROFS 内容包和校验树。范围为工作区哈希或管理员批准的 `public` |
| `checkpoints/<session>/<generation>/` | 深度暂停时的工作盘、可选内存和清单。启用增量存储后，加密部件使用分块索引 |
| `snapshots/<id>/` | 用于创建新沙箱的命名快照 |
| `blocks/v1/` | 启用[增量检查点与快照](incremental.zh-CN.md)后写入的密封块 |

浅暂停将进程保留在 Worker 上。深度暂停先上传密封文件再提交暂停状态。缓存未命中时，Worker 按已保存的摘要核验目标对象。恢复内存仍要求兼容的 gVisor、Worker 密钥和存储。请保留原密钥环。[检查点垃圾回收](incremental.zh-CN.md)不处理镜像对象。已有的本地快照不会自动补传。原生安装默认使用本地存储。

在一次性测试环境中，启动 Compose 和 Worker 前设置非默认 API 端口及以 `osci` 开头的唯一 `COMPOSE_PROJECT_NAME`。用 `npm ci --prefix tests --ignore-scripts` 安装 SDK 依赖，以 Worker 所属用户执行 `node tests/compose-artifacts.mjs`。测试会移除自己创建的本地缓存条目以验证远程恢复。

## 数据与调优

- PostgreSQL 容器上限 2 GiB，共享缓冲区 256 MiB，连接数 100，每次排序或哈希操作 4 MiB，维护内存 64 MiB。有效缓存大小 768 MiB 仅供规划器估算。提高连接数或工作内存前先计算并发查询内存预算。WAL 压缩和分散检查点写入有助于减少突发写入。
- Redis 容器上限 512 MiB，数据上限 256 MiB。AOF 每秒同步一次。禁止淘汰策略保留活动键，达到上限时拒绝新写入。提高上限前检查内存和被拒绝的命令。
- Prometheus 数据块最多保留 15 天或 5 GB。为 WAL 和活跃数据另留空间。Grafana 启动时加载运行时、容量和租户仪表盘。
- 将包含生成密钥的命名卷与宿主 Worker 的 `.state/compose-worker` 一起保管。升级前备份 PostgreSQL 和 Worker 数据。`docker compose down` 保留卷，添加 `-v` 会销毁卷。切换版本前停止写入，Worker 与管控服务使用同一发行版本。

## 自动发布

[CI 工作流](../.github/workflows/ci.yml)在拉取请求、推送 main、手动触发和正式发布时运行。它构建控制台、检查协议覆盖、运行 Rust 测试并重建 Compose 服务。拉取请求和正式发布还会安装宿主机 Worker，连接到已测试的管控服务，检查沙箱启动并运行 Agent 示例。[多机镜像分发测试](../tests/distribution/README.zh-CN.md)需单独执行。

维护者在仓库 Actions 中设置 `DOCKERHUB_USERNAME` 和 `DOCKERHUB_TOKEN`，使用有权写入 `opensandboxlabs/opensandbox` 的 Docker ID 和读写令牌。发布 GitHub Release 时采用兼容 Docker 的标签，例如 `v2.0.0`。发布任务用发行标签推送已测试的 Linux amd64 产物，该示例还会添加 `2.0.0` 标签。仅非预发布版本更新 `latest`。拉取请求不会执行发布任务。

### 原生 Worker

通过 SSH 注册时，在管控服务和源 Worker 设置相同的制品端点与桶。将两份桶凭证放入各自的私有状态目录，先启动源 Worker 发布内置镜像。可使用可达的 HTTPS 端点或明确指定端口的 127.0.0.1 本机 HTTP 端点。后者通过 SSH 反向转发到 Worker 回环端口 39000。启用制品存储后，注册归档包含镜像摘要和服务凭证，Worker 另行获取缺失的镜像数据。已配置签名分发时，归档还会携带验签公钥。签名私钥仅保留在发布节点上。请限制 Worker 安装目录的访问权限。
