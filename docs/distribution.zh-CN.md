# 按需分发签名镜像

[技术文档](README.zh-CN.md) · [English](distribution.md)

**主干只运行签名镜像，新部署自动启用。** 单机和多机都默认[按需加载](lazy.zh-CN.md)（`lazy`）。本机有完整包时直接读本地盘，缺块时从 MinIO 或 S3 获取，后台补齐。多机可另外开启 P2P。E2B 客户端沿用模板 ID。已发布的 v2.0.0 请参阅[该版本的手动启用步骤](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/v2.0.0/docs/distribution.zh-CN.md)。

| 目标 | 最短操作路径 |
| --- | --- |
| 单机试用 | [检查宿主机和磁盘](#宿主机与磁盘检查) → [检查发布机](#单机) → [导入一个模板验证](#先用一个模板验证)。沿用内置 MinIO，无需对等网络 |
| 多机用同一镜像 | 先跑通单机，再[共享 S3 源站](#多节点共享-s3-源站)并[接入 Worker](#安装打包的-worker)。需要节点互传时，打包前先配[专用网络](#可选的节点互传) |
| 已有模板或资源池 | [升级前检查](#升级已有资源池) → [迁移已有运行镜像](#发布与检查) → [按节点预热](#管理资源池) |

**验证分发**时，在 **镜像分发 → 模板镜像** 核对节点、共享域和摘要。目标 Worker 的[签名镜像挂载](lazy.zh-CN.md#如何判断实际走了哪条路径)应为 `overlay`，新沙箱应能执行命令。`cachedBytes == bytes` 表示缓存已补齐。[排查上报或挂载失败](#故障定位)

## 选择部署方式

全池使用同一构建版本。体验主干请在专用 Ubuntu 24.04 x86-64 主机上[从源码构建](compose.zh-CN.md)。变更内核模块、切换模式或重启 Worker 前先排空任务。下方主机命令在 root 终端执行。

### 宿主机与磁盘检查

- **预留磁盘空间**。每个去重后的缺失包按完整包长计算。`lazy` 模式下，每个克隆位图另需 16 MiB。另计校验树、元数据、日志、守护进程缓存和工作盘。发布机还需容纳构建输入和临时解包。
- **创建缓存目录**时，选择支持 `fallocate`、硬链接和直接 I/O 的本地文件系统。目录归 Worker 用户所有，权限 `0700`。绝对路径不能含逗号、冒号、反斜杠或换行。
- **检查内核支持**。两种模式均需 loop、dm-verity、EROFS 和 OverlayFS。用真实挂载验证纯数据下层、`metacopy` 和 `redirect_dir`。只有 `lazy` 需要 NBD（256 个设备、`max_part=0`）、dm-clone、nbd-client 和带 curl 插件的 nbdkit。安装需访问 apt，发布机缺少 `mkcomposefs` 时还会下载 ComposeFS 源码。

<details>
<summary>使用 Dragonfly 时如何估算临时空间</summary>

分片和正在补齐的本地包可能同时占盘，峰值接近两份。Worker 代理每 15 秒检查一次，任务闲置 90 秒后可回收，持续访问会延长保留时间。独立种子每 60 秒检查一次，保留 6 小时。每个守护进程的 20 GB 阈值不能抵作预留空间。管理台只清理 Worker 管理的无引用包，分片由代理回收。用一次 `du` 核对两处占用，避免重复统计硬链接。

```bash
volume=$(docker volume inspect opensandbox-dfdaemon --format '{{.Mountpoint}}')
du -sh /var/lib/opensandbox/distribution/scoped "$volume"
```

</details>

### 单机

安装器在发布机准备工具和 Ed25519 密钥对。请安全备份 `/etc/opensandbox/distribution.key`，权限设为 `0600`，仅发布机保留私钥，Worker 只接收 `distribution.pub`。若只剩公钥，需恢复原私钥。

已有环境若显式配置了 `local`，升级后仍按整包加载。切换至 `lazy` 前请先[检查依赖](#宿主机与磁盘检查)并排空节点。每台主机预留 `127.0.0.1:65111` 给 Worker 的本地读取服务，端口无需对外开放。

需要覆盖默认值时，在[主机配置](configuration/host.zh-CN.md)中设置 `OPENSANDBOX_DISTRIBUTION_MODE` 和 `OPENSANDBOX_DISTRIBUTION_DIR`。源码默认目录为 `$OPENSANDBOX_STATE/distribution`，发行包为 `/var/lib/opensandbox/distribution`。以下检查先[加载发布机环境](#发布与检查)。已有源码发布机缺工具时，先在该环境中执行 `bash deploy/distribution.sh publisher`。

```bash
uname -r
bash deploy/distribution.sh check
df -h "${OPENSANDBOX_DISTRIBUTION_DIR:-${OPENSANDBOX_STATE:?}/distribution}"
curl -fsS --retry 20 --retry-connrefused --retry-delay 2 http://127.0.0.1:18790/readyz
curl -fsS http://127.0.0.1:18789/readyz
```

### 多节点共享 S3 源站

**标准发行版**沿用本机 MinIO。[SSH 接入](#安装打包的-worker)会把源站转发到远端 Worker 的 `127.0.0.1:39000`。发布机保管私钥，远端节点只接收签名密钥对中的公钥。系统桶禁止向租户开放。

<details>
<summary>自管 S3 源站或手动配置验签节点</summary>

| 在哪里 | 配置或检查 |
| --- | --- |
| 发布机与 Worker | `OPENSANDBOX_ARTIFACT_ENDPOINT` 填不含桶路径的 HTTPS 根地址，`OPENSANDBOX_ARTIFACT_BUCKET` 填同一系统桶。标准 Compose 固定了内部端点和桶名，[环境文件](configuration/host.zh-CN.md)不能直接改成外部源站 |
| 凭据和读写 | 通过 `OPENSANDBOX_CONFIG_DIR` 或状态目录提供 `artifact-access` 和 `artifact-secret`。验证发布机能写入，Range GET 返回 206，`Content-Range` 和长度正确 |
| 手动验签节点 | 设置 `OPENSANDBOX_REMOTE_WORKER=1` 和目标模式，执行 `bash deploy/distribution.sh install`。为 Worker 指定缓存目录和公钥路径。通过可信渠道单独分发 `distribution.pub` 并核对指纹。禁止下发私钥。 |

</details>

### 安装打包的 Worker

在管控机上逐台接入。替换示例地址并核对 SSH 主机身份。命令读取 `/etc/opensandbox/opensandbox.env`。配置 S3 后 `worker-add` 默认用 `lazy`，显式设置 `OPENSANDBOX_DISTRIBUTION_MODE=local` 可改用整包。没有制品端点时，接入包携带内置镜像完整签名包，仅支持 `local`。需要互传时先[配置专用网络](#可选的节点互传)，再选择对应命令。

**仅用源站**时执行以下命令。

```bash
sudo opensandbox-release worker-add 192.0.2.10 ubuntu
```

**已配置互传**时改用以下命令。环境文件中的同名设置会覆盖命令传入的代理、可用区和带宽。

```bash
sudo env OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001 \
  OPENSANDBOX_DISTRIBUTION_ZONE=zone-a OPENSANDBOX_LINK_MBPS=1000 \
  opensandbox-release worker-add 192.0.2.10 ubuntu
```

安装包内有公钥和服务凭据。请通过受保护的通道传输，禁止打印归档流。远端配置写入 `/opt/opensandbox-worker/.state/artifacts.env`。安装脚本自动准备依赖，启用代理时会启动 dfdaemon。

<details>
<summary>手动安装已解包的 Worker 和检查服务</summary>

使用 Ubuntu 24.04 x86_64、systemd 和 cgroup v2 的 CPU、内存、PID 控制器。SSH 部署流程解包后以 root 执行下列命令。手动安装时依次填入节点 ID、池 ID、Worker 本地端口、本地转发的 PostgreSQL 和 Redis 端口、命名空间、地域。管控机需单独维护隧道。

```bash
cd /opt/opensandbox-worker
bash deploy/worker-install.sh "$NODE" "$POOL" "$PORT" "$PGPORT" "$REDISPORT" "$NAMESPACE" "$REGION"
systemctl is-active opensandbox-worker
journalctl -u opensandbox-worker -n 30 --no-pager
```

</details>

### 可选的节点互传

需要独立管理机和至少两台 Worker，每个池、每个可用区使用独立可信的 Dragonfly 集群。预装 Docker、Compose v2、wireguard-tools 和 nftables。安装脚本不创建 WireGuard 网络。

<details>
<summary>配置 WireGuard、管理机和 Worker 代理</summary>

1. 选择与 Docker、管理网和沙箱路由均不重叠的私网 `/24`。脚本会阻断发往该网段却绕过隧道的流量。下表示例为每个对端分配唯一 `/32`。

| 主机 | wg-osb | AllowedIPs（每个对端单独配置） |
| --- | --- | --- |
| 管理机 | 10.42.0.1/24 | 10.42.0.2/32, 10.42.0.3/32 |
| Worker A | 10.42.0.2/24 | 10.42.0.1/32, 10.42.0.3/32 |
| Worker B | 10.42.0.3/24 | 10.42.0.1/32, 10.42.0.2/32 |

2. 每台主机配置 `/etc/wireguard/wg-osb.conf`（`0600`），使用独立本机密钥和表中接口地址。为每个对端填写核验过的公钥、可达 UDP 端点和各自的 `/32`。隧道 UDP 端口只向参与节点放通。
3. 各机的 `/etc/opensandbox/p2p.env` 仅写 `MANAGER_IP=10.42.0.1`。改网段时同步修改所有地址。设 `OTHER_TUNNEL_IP` 为另一成员的隧道地址，在各机启动隧道、核对路由，产生流量后检查握手时间。

```bash
systemctl enable --now wg-quick@wg-osb
ip -4 -o addr show dev wg-osb
ip route get "${OTHER_TUNNEL_IP:?}"
wg show wg-osb latest-handshakes
```

4. 管理机执行 `sudo bash deploy/distribution.sh cluster`，部署管理器、调度器和两个种子。手动安装的 Worker 执行 `sudo bash deploy/distribution.sh peer` 部署 dfdaemon，打包安装会自动执行。仅在隧道内放通管理机 TCP 65003、8002、4010/4015、4020/4025 和 Worker TCP 4000/4005、65112。65001 和 65111 仅限本机。
5. 在参与互传的 Worker 设置 `OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001`。同地域有多个可用区时用 `OPENSANDBOX_DISTRIBUTION_ZONE` 区分，默认按地域划分。重启后检查 **镜像分发**。只建隧道不会注册对端。

</details>

## 先用一个模板验证

确认测试池中有发布机能领取[镜像导入任务](docker-images.zh-CN.md)。仅验签的 Worker 无法发布模板。为 CLI 设置 `OPENSANDBOX_URL`，安全注入工作区 `E2B_API_KEY`。

```bash
opensandboxctl import-image my-python python:3.12-slim --options '{"memoryMB":512}' --wait
```

1. 等任务 `ready`。在 **沙箱模板 → Docker 镜像 → 导入记录** 保存 `templateID` 和 `imageDigest`。注入 Guest 后的运行镜像摘要可能与仓库源镜像不同。
2. 用 `templateID` 通过 [E2B 客户端](guides/e2b.zh-CN.md)新建沙箱，依次执行 `/usr/local/bin/python --version` 和 `/usr/local/bin/python -c "import ssl; print(ssl.OPENSSL_VERSION)"`。记录沙箱 ID、资源池和首次得到正确输出的耗时。
3. 在 **镜像分发 → 模板镜像** 对照共享域、镜像摘要、节点和缓存进度。在实际运行节点[检查挂载](lazy.zh-CN.md#如何判断实际走了哪条路径)，`scoped/<scope>/roots/<image>` 应显示 `overlay`。首次访问缺失文件时可能等待下载。
4. 删除沙箱，在同一节点、相同构建和预热池配置下重测。导入试跑可能已预热发布机，测冷读请选没有副本的另一台 Worker。镜像预热不预留运行中的沙箱。

## 升级已有资源池

1. **保留旧来源。** 排空资源池、停止写入，备份 PostgreSQL、密钥、Worker 状态和对象存储。盘点现用模板、回滚版本、快照及暂停会话引用的运行镜像摘要，保留原 OCI 布局和已授权应用包归档。
2. **在发布机迁移。** 使用新版本二进制，沿用原签名密钥。首次使用签名时由安装器创建密钥对。逐域、逐摘要[核验已有签名镜像并迁移缺失项](#发布与检查)。已授权应用包要在撤权前迁移。新 Worker 无法启动或恢复未签名的镜像。
3. **先验收再清理。** 管控和 Worker 使用同一版本。先在一个池[预热](#管理资源池)，用旧模板 ID 新建沙箱并核对已知文件，恢复暂停会话，从留存快照克隆。用到应用包时还要检查 `/app` 和 `/deps`。迁移不会自动删除旧来源。等所有引用版本和恢复路径验证通过、回退也不再依赖后，再手动清理。

从 v1.9 升级时，E2B 代码继续使用原有模板 ID。使用原生 Go SDK 时，依赖和代码中的导入路径都需改为 `github.com/OpenSandbox-Labs/OpenSandbox/sdk/go/v2`。详见 [SDK 安装](../sdk/README.zh-CN.md)。

## 发布与检查

新构建和导入自动发布。升级时按制品类型选迁移命令。服务端校验工作区权限，共享域哈希无法防御不可信的宿主机管理员。

| 检查 | 能确认什么 |
| --- | --- |
| `distribution verify` | 清单签名、共享域、镜像、元数据和哈希树通过校验。不会下载所有包 |
| `distribution verify-packs` | 核对所有本地内容包的长度和摘要，须等整包下载完成后执行 |
| `distribution status` | 本地有哪些签名清单 |
| [预热任务](#管理资源池)的 `succeeded` | 目标节点的挂载已准备好。是否全部下载仍需查看缓存进度 |

<details>
<summary>加载发布机环境</summary>

在发布机 root 终端使用新版本二进制，沿用服务状态目录、命名空间、端口、存储凭据和签名密钥。**源码 Compose** 在仓库根目录执行下列命令，示例使用默认路径。原生安装使用 `$PWD/.state` 和原存储配置。

```bash
set +x
export OPENSANDBOX_STATE="$PWD/.state/compose-worker"
export OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:${OPENSANDBOX_ARTIFACT_PORT:-19000}
export OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
```

支持该功能的**发行包**改用下方配置。

```bash
cd /opt/opensandbox/current
set +x
set -a
source /etc/opensandbox/opensandbox.env
set +a
export OPENSANDBOX_STATE=${OPENSANDBOX_STATE:-/var/lib/opensandbox/compose-worker}
export OPENSANDBOX_DISTRIBUTION_DIR=${OPENSANDBOX_DISTRIBUTION_DIR:-/var/lib/opensandbox/distribution}
export OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:${OPENSANDBOX_ARTIFACT_PORT:-19000}
export OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
```

</details>

**运行镜像。** `TEAM_ID` 填原工作区 ID，`IMAGE` 填可信运行镜像 `imageDigest` 的 64 位小写十六进制值，去掉 `sha256:`。按原模板或快照记录核对归属，不能用仓库标签或 `sourceDigest`。发布机需要 `umoci`、签名私钥和验签公钥。

迁移先查指定域内的清单并验签。未签名的镜像从原 `.cache/oci/$IMAGE` 布局或原桶的 `oci/images/<digest>/blobs/sha256/` 读取。发行包的 `.cache/oci` 指向 `/var/lib/opensandbox/oci`。仅当按镜像存放的清单不存在时才读旧 `oci/blobs/sha256/`，不同来源的层不会混用。遇到缺失或损坏的输入，应先恢复原始数据再重试。

计算共享域时不要在 ID 后添加换行。仅管理员批准的公共镜像可将第一行替换为 `SCOPE=public`。禁止把私有数据发布到公共域。

```bash
SCOPE=${TEAM_ID:+$(printf %s "$TEAM_ID" | sha256sum | cut -d' ' -f1)}
./target/debug/opensandbox distribution migrate "${SCOPE:?}" "${IMAGE:?}"
./target/debug/opensandbox distribution verify "$SCOPE" "$IMAGE"
./target/debug/opensandbox distribution status
```

已有签名镜像时，从 `distribution verify` 开始。等目标 Worker 上 `cachedBytes == bytes`，在该节点运行 `./target/debug/opensandbox distribution verify-packs "$SCOPE" "$IMAGE"` 并核对[实际挂载](lazy.zh-CN.md#如何判断实际走了哪条路径)。

**已授权应用包。** 对挂载到 `/app` 和可选 `/deps` 的应用包，使用所属工作区 ID 和该工作区 `GET /console/artifacts` 返回的应用包清单摘要。`MANIFEST` 只填其中的 64 位十六进制值，下方命令会补上前缀。

```bash
./target/debug/opensandbox oci-migrate "${TEAM_ID:?}" "sha256:${MANIFEST:?}"
```

迁移时保留工作区授权。发布机须沿用服务的 PostgreSQL、Redis 连接及 `worker.key`、`session.key`，并能读取原数据库或原桶内匹配的旧归档。缺归档时，用 `./target/debug/opensandbox oci-import "$TEAM_ID" "sha256:$MANIFEST" /absolute/path/to/original-layout` 导入原始布局。使用返回的 `scope` 和 `image` 检查签名视图，应用包清单摘要与视图的镜像摘要不同。

<details>
<summary>在远端 Worker 上验签并列出本地清单</summary>

在目标节点用相同的 `SCOPE` 和 `IMAGE`，保持 SSH 隧道可用。root 终端加载该节点的配置。验签公钥应独立于制品桶分发，Worker 按可信清单核对元数据摘要、包长度、摘要和根哈希。

```bash
cd /opt/opensandbox-worker
set +x
set -a
source .state/artifacts.env
set +a
export OPENSANDBOX_STATE="$PWD/.state" OPENSANDBOX_REMOTE_WORKER=1
./target/debug/opensandbox distribution verify "${SCOPE:?}" "${IMAGE:?}"
./target/debug/opensandbox distribution status
```

</details>

## 管理资源池

打开 **运维中心 → 镜像分发**（`/admin/distribution`）。`admin` 和 `ops` 可查看，仅 `admin` 可修改。

| 操作 | 在哪里做 | 如何确认 |
| --- | --- | --- |
| 预热 | **节点缓存 → 预热镜像**，填共享域和摘要 | 在 **分发任务** 按任务 ID 查状态。`queued` 表示已受理，`succeeded` 表示已准备挂载，失败查 Worker 日志 |
| 等缓存补齐 | **模板镜像**，按节点、共享域和镜像定位 | 先确认节点在近 15 秒内有正常上报。等 `cachedBytes == bytes`，在 `stats.packs` 核对包 ID 后再[演练离线](#演练源站离线) |
| 暂停或恢复后台下载 | **节点缓存**，选择暂停或恢复 | 手动状态会保留。前台仍可能读取缺失块，`resume` 仅解除手动暂停 |
| 清理闲置缓存 | 先排空会话，从 **模板镜像** 选择共享域和摘要 | 使用中的共享包会保留。从节点发起且不指定镜像和共享域会请求全节点清理 |
| 修改带宽或允许互传 | **资源池策略 → 编辑策略** | 保存会用完整策略取代自动选择。禁止互传时，在接入节点前将 `p2p` 和 `uploads` 都设为 `false`，本地复用仍开启 |

<details>
<summary>用管理 API 查询、预热或修改带宽</summary>

安装 jq，将 `BASE` 设为 HTTPS 管控地址，通过安全渠道提供短期管理员会话 `SESSION`。先查询，再从响应中选择 `NODE` 和 `POOL`。

```bash
set +x
api() {
  printf 'x-opensandbox-session: %s\n' "${SESSION:?}" | curl -fsS -H @- -H 'Content-Type: application/json' "$@"
}
url="${BASE:?}/admin/api/distribution"
api "$url" | jq '{pools,nodes,commands}'
```

以下请求发起预热。`IMAGE` 和 `SCOPE` 取自[发布结果](#发布与检查)。按返回的任务 ID 查询状态，并检查目标镜像缓存。

```bash
body=$(jq -nc --arg image "${IMAGE:?}" --arg scope "${SCOPE:?}" '{action:"preheat",$image,$scope}')
api "$url/nodes/${NODE:?}" -d "$body"
api "$url" | jq '.commands'
api "$url" | jq --arg node "$NODE" --arg scope "$SCOPE" --arg image "$IMAGE" '
  .nodes[] | select(.id == $node) | .stats.images[]?
  | select(.scope == $scope and .image == $image)
  | {image, scope, cachedBytes, bytes, sharedBytes, addedBytes, packIds}'
```

仅在需要调整带宽时执行下方写操作。先保存并核对原策略。`PUT` 会保存完整策略，示例保留其他字段并将后台比例设为 20%。

```bash
policy=$(api "$url" | jq -ce --arg id "${POOL:?}" '.pools[] | select(.id==$id) | .policy') &&
  api -X PUT "$url/pools/$POOL" -d "$(jq '.backgroundPercent=20' <<<"$policy")"
```

节点 `POST` 仅传 `action` 为 `stop` 或 `resume` 即可暂停或恢复。定向清理时提交 `clean` 并同时传 `image` 和 `scope`。未配置 `OPENSANDBOX_ARTIFACT_ENDPOINT` 时，Worker 跳过镜像自动回收并拒绝 `clean`，避免误删本地唯一副本。

</details>

### 节点何时互传

`local` 模式按带宽和并发预算直接从源站下载缺失的完整包。开启上传后，可向获准的对端提供本机已校验的完整包。关闭 `originFallback` 可能导致冷节点无法取回缺失数据。

| 条件 | 行为 |
| --- | --- |
| 未保存策略 | 同池同区至少两台 `ready` 节点的当前实例在 15 秒内上报心跳和不同隧道地址时，全池自动开启 P2P 和上传。条件消失后关闭，单节点默认关闭 |
| 直连来源 | 同池、同私网 `/24`，允许上传，心跳和上报均在 15 秒内。默认不跨区，跨区需双方允许。`seeds` 可填同池不重复的优先节点 ID |
| `lazy` 缺块读取 | 本机校验通过的内容 → 轮换尝试授权对端 → 仅公共包可用的 Dragonfly 代理 → 源站 Range 请求。私有包绕过代理。`originFallback` 默认开启，关闭后缺块可能读失败，清单和元数据仍可能访问源站 |

<details>
<summary>直连授权、时钟与策略过期</summary>

每个窗口可选不同来源。`maxSources` 默认 4，范围 1–16，每个窗口最多依次尝试 16 个直连来源。

直连互传和公共包代理都要求配置 Worker 代理与专用隧道。直连来源须上报同一共享域内已经完整校验的包，双方还需持有引用该包的同一份签名清单。请求绑定双方 Worker 实例、签名清单、路径、字节范围和时间戳。保持时钟偏差在 15 秒内。策略超过 45 秒未刷新，Worker 停止对等传输。回源仍依赖上次的回退配置、PostgreSQL 和对象存储。

</details>

### 哪些读取优先？

<details>
<summary>查看前台读取、预读、后台回填和主动复制的优先级</summary>

下表描述 `lazy` 模式下的调度行为。Worker 按进程统计活跃操作，无法把每个 NBD 请求归属到具体沙箱，也不保证严格抢占。

| 优先级 | 场景 | 实际行为 |
| --- | --- | --- |
| P0 | 运行中沙箱等待数据 | call、connect、browser、pause、snapshot 活跃时，后台回填按四分之一预算运行，暂缓新热点预读和主动复制。 |
| P1 | 新沙箱启动 | start 期间后台回填按一半预算运行，若同时有 P0 则按 P0。两类前台读取均绕过回填队列，有直连来源时优先使用 256 KiB 窗口。 |
| P2 | 历史启动热点文件 | 按共享域和镜像在进程内采样，尽力向内核建议预读。最多 64 个文件，每个 1 MiB，总计 8 MiB。OPENSANDBOX_IMAGE_PREFETCH=0 可关闭。 |
| P3 | 后台补齐整包 | 单条限速队列轮流处理各包，每步最多并发读取四个 256 KiB 块。校验和本地切换完成后才共享。 |
| P4 | 预计即将使用的其他模板 | 由缓存规则选择副本。活跃启动、命令和资源压力会暂缓新的主动复制任务，已开始的传输可能继续。没有预测 Agent 下一次使用哪个模板的模型。 |

调度可优先考虑本地缓存、共享包、热点文件和同区来源，队列过长会减分。节点资格、资源池限制和容量准入仍然生效。手工预热单独准备挂载。

</details>

### 带宽与压力

| 配置 | 默认值与范围 | 作用 |
| --- | --- | --- |
| `OPENSANDBOX_LINK_MBPS` | 1000 Mbps，整数 1–1000000 | Worker 限速基准。未配置时，网络压力采样使用可获得的网卡速率 |
| `uploadPercent`、`maxUploads` | 20%（1–100）、8（1–64） | 按默认链路计算，直连上传共用 25 MB/s |
| `backgroundPercent` | 30%（1–100） | 默认各包回填共用 37.5 MB/s。前台读取绕过队列，实际吞吐取决于负载 |
| `OPENSANDBOX_ORIGIN_CONCURRENCY`、`OPENSANDBOX_ORIGIN_MIBPS` | 32 次并发、512 MiB/s，均为正整数 | PostgreSQL 协调全局 Range 回源预算，各节点保持一致 |
| `cpuPercent`、`networkPercent`、`diskPercent` | 80%、75%、80%（各 1–100） | 达到阈值可暂停回填、预热和互传。磁盘容量压力可触发清理，仅 I/O 忙不会触发清理 |

持续排队时查 `effective.reasons`。手动暂停、排空、内存压力或迁移也会限制后台任务，前台读取仍可能回源。

<details>
<summary>Dragonfly 限速、防火墙和升级</summary>

每个守护进程独立限制上传 64 MB/s、下载 128 MB/s、回源 32 MB/s。Worker 在 `wg-osb` 上续期 45 秒的 nftables 租约。关闭上传或停止分发后，策略生效即阻止其他节点读取本机代理缓存。失联后租约到期停传，磁盘缓存保留。隧道按分发端口的总流量限速，包含协议开销。管理机和种子仍可提供各自的公共缓存。

公共包代理使用 `schedulingPolicy: always`。默认 `auto` 模式下，4 MiB 范围请求可能绕过调度器。升级后逐台排空 Worker，重新执行 `bash deploy/distribution.sh peer` 更新规则和防火墙。禁止向共享网络暴露端口。

</details>

## 读取链路与故障恢复

[文件共享与按需读取原理](implementation/distribution.zh-CN.md) · [复现多机测试](../tests/distribution/README.zh-CN.md) · [v2.0.0 原始样本](benchmarks/distribution-v2.0.0.json)

### 故障定位

| 现象 | 先查什么 | 如何处理 |
| --- | --- | --- |
| 无上报或挂载 | 加载 Worker 环境后运行 `bash deploy/distribution.sh check`，检查验签公钥与签名索引 | [迁移旧镜像](#升级已有资源池)或恢复可信制品。`lazy` 缺 `/dev/nbd255` 时安装后安排重启，严禁在线卸载在用模块 |
| 任务排队 | 上次上报、`effective.reasons`、[资源水位](#带宽与压力) | 解除对应限制。`resume` 只解除手动暂停 |
| 磁盘不足 | 缓存盘剩余空间和 inode | 暂停后台任务并停止新调度，按域和摘要定向清理。手动清理可能删除闲置默认镜像。活跃会话、共享包和并发挂载可能阻止释放 |
| 克隆停滞 | `dmsetup status`、`journalctl -k` 和 Worker 日志 | 巡检会尝试重连 NBD 只读源。设备耗尽时清理闲置镜像或扩容。严禁强拆设备、删除位图或在线卸载模块 |
| 签名、挂载或读取错误 | 隔离节点，核对公钥指纹、共享域、摘要、源站对象和内核日志 | 选中签名镜像后挂载失败会中止准备。排空节点并恢复可信内容，再清理闲置副本和预热。严禁绕过校验或手动删除挂载中的文件 |
| 读取变慢 | 上报时间、队列、磁盘、WireGuard 握手、dfdaemon 和源站 Range | [比较传输计数](#核对传输量)。重启后用 `status` 和新沙箱中的实际命令确认恢复 |

**切换模式**前先排空节点。从 `lazy` 切换到 `local` 时，先补齐下载或通过控制台清理闲置的未完整挂载。发行包发布机修改 `/etc/opensandbox/opensandbox.env` 后，先运行 `release=$(sudo readlink /opt/opensandbox/current)`，再执行 `sudo opensandbox-release install "${release##*/}"` 同步依赖和 systemd 设置，再[检查挂载](lazy.zh-CN.md#如何判断实际走了哪条路径)。移除缓存目录变量只会恢复默认路径，两种模式都要求验签。

<details>
<summary>数据如何挂载，以及磁盘不足时如何回收</summary>

发布机通过 ComposeFS 元数据将文件路径关联到内容哈希，在同一共享域复用已有包，将新增内容写入只读 EROFS 包。在 `distribution/v2/<scope>/` 下先上传对象，最后发布签名清单。OverlayFS 把元数据和包内容关联起来，dm-verity 按签名中的根哈希校验块。`lazy` 模式下，dm-clone 从只读 NBD 源向本机复制缺失区域。Worker 通过回环地址处理 Range 请求，可在后台补齐剩余数据。沙箱写入仍相互隔离。

私有镜像按工作区 ID 划分共享域，公共镜像用独立域。工作盘、挂载卷、快照和[会话检查点](implementation/runtime.zh-CN.md)不占用该镜像缓存。预留空间失败时只撤回本包新申请的文件，保留已有有效断点。配置 S3 源站后，容量压力下每轮最多尝试回收一个无引用镜像，跳过近 120 秒修改过的清单，保护默认和桌面镜像。

</details>

### 验证增量构建

在同一发布机、同一共享域只改一个文件，发布第二版。在同一 Worker 保留两版并比较 `nodes[].stats.images[].packIds`。将仅 B 引用的包按清单大小求和，得到 A 到 B 的新增字节。参见[清单对比示例](implementation/distribution.zh-CN.md)。

<details>
<summary>包复用条件和缓存指标</summary>

更换发布机后，先挂载 A 并等待完整下载，再构建 B。构建器会从已校验的本地包重建缺失的文件索引。改一个字节也会改变整个文件摘要。未变对象可复用整个旧包，即使包中有些字节已不再需要。构建器以 2 GiB 为目标分组，超大文件可独占一个包。为满足 256 包上限，可能重新合并复用收益较小的对象。

- `sharedBytes` 统计多个本地清单引用的整包字节，`addedBytes` 统计当前未共享的包字节。
- rawBytes 按包引用累计，uniqueBytes 在各自范围内去重，physicalBytes 统计已回填字节，allocatedBytes 根据包数据占用的磁盘块估算。构建输入、元数据、哈希树和守护进程缓存都不计入这些指标。
- queue 统计未完成包数。最终校验时 cachedBytes 可能比 bytes 少 4096。等待两者相等并在 stats.packs 核对包 ID。hotBytes 统计内核接受的预读建议字节，hotCachedBytes 仅在完整缓存时计入这部分字节，两者都不能证明热点仍驻留内存。
- mountMs 记录挂载准备时间，coldMs 和 warmMs 是按进程内历史区分的 Worker 启动样本。客户端首次有效输出耗时单独记录。

</details>

### 核对传输量

对同一 Worker 实例连续取两次快照求差，进程重启会重置计数。验证互传时让 A 完整缓存一个包并等到上报。让缺包的 B 在同一共享域预热相同镜像并运行示例，比较 B 的 `peerBytes` 和 A 的 `uploadBytes` 增量。增量为零时排查本地复用、对端资格或回源。

<details>
<summary>区分直连、代理、回源和本地回填字节</summary>

计数器统计应用层载荷，不能直接换算成网卡流量。

| 计数器 | 统计范围 |
| --- | --- |
| originBytes | 直接从源站收到的包数据 Range 载荷，包含 `local` 模式的整包下载。 |
| verityBytes | Worker 传输服务运行时，以 2 MiB 分段获取至少 4 MiB 的哈希树，最多六段同时在途。接收后即累计，早于最终摘要校验。排除较小的树、元数据、清单、本地复用和独立 CLI 验证。 |
| peerBytes / dragonflyBytes | 直连对端载荷 / 代理载荷。代理可能使用本地缓存、其他守护进程或源站，不能与 originBytes 简单相加估算源站账单。 |
| downloadBytes / uploadBytes | 收到的包数据（含 `local` 整包下载）/ 直连上传字节。uploadBps、downloadBps 单位为字节每秒。排查重试时查看 peerStats、windowHits、windowMisses、invalidBlocks。 |
| hydrationBytes | 后台复制写入量，重复写入可能再次计数。进度看 cachedBytes。 |

</details>

### 演练源站离线

1. 在隔离节点确认已验签的清单、元数据、哈希树和全部所需包都在本地。重启主机时还需补齐启动镜像。
2. 保持管控服务可用，隔离镜像源站和对端，新建沙箱重复 Python 测试。结果只适用于该镜像，其他模板、导入、检查点和外部依赖仍可能需要联网。
3. 未补齐时，应用可读本地数据，访问缺块可能报 I/O 错误。恢复来源后由应用重试失败的读取并校验结果。平台不会填零或自动重放命令。

重启后，`lazy` 节点根据本地签名清单重新注册来源，按持久化位图续传。`local` 节点到挂载时才处理未完成的包。`status` 有记录仅说明本地存在清单。缺签名镜像、验签失败、共享域或摘要不符、挂载出错都会中止准备，运行时不再回退到 OCI。请先恢复可信公钥和匹配的制品再重试。
