# 按需分发签名镜像

[技术文档](README.zh-CN.md) · [English](distribution.md) · [文件共享与按需读取原理](implementation/distribution.zh-CN.md) · [复现多机测试](../tests/distribution/README.zh-CN.md) · [v2.0.0 原始样本](benchmarks/distribution-v2.0.0.json)

**v2 签名分发默认关闭。** 启用后，同一共享域内的不同模板可复用内容相同的只读文件，沙箱也可以在镜像尚未下载完成时启动。E2B 客户端继续使用模板 ID。默认 OCI 路径和独立共享盘镜像见 [Worker 如何加载模板镜像](lazy.zh-CN.md)。

例如，编程 Agent 可以先启动 Python。如果后台尚未补齐大型数值库，首次导入时再取缺少的数据块。网络慢时首次读取可能阻塞。若对延迟敏感，可在突发流量前预热，等缓存补齐后再接入流量。

发布机用 ComposeFS 保存各模板的文件名和属性，用不可变的 EROFS 包存放文件内容。私有镜像按工作区 ID 划分共享域，公共镜像使用独立的域。工作盘、挂载卷、快照和[会话检查点](implementation/runtime.zh-CN.md)都在此缓存之外。

## 升级已有资源池

先排空资源池，备份数据库、密钥和对象存储，再将管控与 Worker 升到同一版本。第一次启动保持分发关闭，用已有模板跑通创建和执行。随后只启用一台发布机和一个测试池，按下文从已校验的 OCI 布局发布选定的运行镜像，再预热。保留完整 OCI 镜像用于兼容和回退，用同一模板验证重启、回退，再逐步扩大范围。

如果使用挂载到 `/app` 和可选的 `/deps` 的已审批应用包，先核对每个工作区都有完整归档或签名视图。只有已交付的会话恢复时缺少当前私有副本，Worker 才能校验并只读使用旧本机缓存。新建实例、快照克隆和预热都需要当前授权和已校验副本。缺少归档时，先在获批的导入节点重新导入，再测试新建。

从 v1.9 升级时，E2B 代码继续使用原有模板 ID。使用原生 Go SDK 时，依赖和代码中的导入路径都需改为 `github.com/OpenSandbox-Labs/OpenSandbox/sdk/go/v2`。详见 [SDK 安装](../sdk/README.zh-CN.md)。

## 先用一个模板验证

1. 按下文配置发布机和一个 Worker。测试期间，给测试池的其他 Worker 设置 `OPENSANDBOX_IMAGE_IMPORT=0` 并重启，让发布机独自领取 [Docker 镜像导入](docker-images.zh-CN.md)任务。为 CLI 设置 `OPENSANDBOX_URL`，安全注入 `E2B_API_KEY`。执行下方命令，等状态变为 `ready`。在**沙箱模板 → Docker 镜像 → 导入记录**中打开任务详情，保存 `templateID` 和 `imageDigest`。注入 Guest 后，运行镜像摘要可能与仓库源镜像不同。
2. 在 [E2B 客户端](guides/e2b.zh-CN.md)中使用 `templateID`。依次执行 `/usr/local/bin/python --version` 和 `/usr/local/bin/python -c "import ssl; print(ssl.OPENSSL_VERSION)"`。记录沙箱 ID、首次验证输出成功的耗时及资源池。删除沙箱后在同一节点重新创建并比较，保持构建版本和预热池配置一致。
3. 请运维在管理台的**镜像分发 → 模板镜像**中核对共享域、摘要和节点，比较每次运行前后的缓存进度。导入试跑可能已经预热发布机。测冷读时请另选没有本地副本的 Worker。预热镜像不会预留运行中的沙箱。

```bash
opensandboxctl import-image my-python python:3.12-slim --options '{"memoryMB":512}' --wait
```

## 选择部署方式

在专用 Ubuntu 24.04 x86-64 主机完成[基础安装](quickstart.zh-CN.md)，先确认本地 Worker 和 /readyz 正常。单机只做发布机配置。多机先接入源站，如需互传，在打包前准备对等网络。全程使用同一 v2 版本。修改内核模块或重启 Worker 前先排空已有任务。

### 宿主机与磁盘检查

在宿主机使用 root 终端。安装程序需要访问 apt，缺少 mkcomposefs 时会下载 ComposeFS 源码。脚本配置 NBD（256 个设备、max_part=0）、loop、dm-clone、dm-verity、EROFS 和 OverlayFS。内核须支持 OverlayFS 纯数据下层、metacopy 和 redirect_dir。脚本检查模块、工具及 nbdkit 的 curl 插件，还需要实际挂载镜像验证这些选项。

使用支持 fallocate、硬链接和直接 I/O 的本地文件系统。缓存目录使用不含逗号、冒号、反斜杠或换行符的绝对路径，归 Worker 运行用户所有，权限设为 0700。冷节点首次读取前就要为**每个去重后的缺失包预留完整包长，另加每个克隆位图 16 MiB**。还要留出校验树、元数据、日志、守护进程缓存和沙箱写盘空间。发布机另需为每个完整 OCI 布局、临时解包和生成包预留空间。例如缺两个各 1 GiB 的包，其他开销之外至少预留 2 GiB 加 32 MiB。按需读取可以减少启动前的传输量，磁盘仍要预留。

启用 Dragonfly 后要计入临时副本。分片与正在补齐的本地包可能同时占盘，峰值接近两份。普通 Worker 的代理每 15 秒检查一次，任务闲置 90 秒后可回收，持续读写会延长保留时间。独立种子每 60 秒检查一次，保留 6 小时。守护进程各设 20 GB 阈值，不能当作预留的空闲空间。管理台的镜像清理只释放 Worker 管理的无引用包，代理缓存独立回收。可用下列命令在 Worker 上核对实际大小，避免把设备目录和只读包之间的硬链接重复计费。

```bash
volume=$(docker volume inspect opensandbox-dfdaemon --format '{{.Mountpoint}}')
du -sh /var/lib/opensandbox/distribution/scoped "$volume"
```

### 单机

快速安装的发行版在 /opt/opensandbox/current 操作，源码构建则进入仓库根目录。发布机在 /etc/opensandbox 创建 Ed25519 密钥对。仅在此机保留权限为 0600 的 distribution.key，并安全备份。启用分发后，默认路径存在私钥即可签名。验证节点不要执行 publisher。

```bash
uname -r
df -h /var/lib
bash deploy/distribution.sh publisher
bash deploy/distribution.sh check
df -h /var/lib/opensandbox/distribution
```

在 /etc/opensandbox/opensandbox.env 中添加或更新以下三行，保留其他配置。发行版 Worker 启动时读取该文件。源码构建请将相同变量传给宿主机 Worker 进程。

```ini
OPENSANDBOX_DISTRIBUTION_DIR=/var/lib/opensandbox/distribution
OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY=/etc/opensandbox/distribution.pub
OPENSANDBOX_DISTRIBUTION_SIGNING_KEY=/etc/opensandbox/distribution.key
```

重启发行版 Worker，等 **镜像分发** 出现新上报。仅服务为 active 无法确认签名镜像已挂载。按开头步骤试用 Python 模板并核对摘要。默认 Compose 使用本地 MinIO，无需对等网络。

```bash
systemctl restart opensandbox-compose-worker.service
systemctl is-active opensandbox-compose-worker.service
curl -fsS http://127.0.0.1:18789/readyz
```

### 多节点共享 S3 源站

快速安装的发行版保留默认 MinIO 端点，SSH 流程会将其转发到远端 Worker 的 39000 端口。独立配置源站时，两端设置 OPENSANDBOX_ARTIFACT_ENDPOINT 为不含桶路径的 HTTPS 服务地址，OPENSANDBOX_ARTIFACT_BUCKET 为同一个系统桶。通过 OPENSANDBOX_CONFIG_DIR 或状态目录中的 artifact-access 和 artifact-secret 提供服务凭据。确认发布端能写入，Range GET 返回 206 且 Content-Range 和长度正确。禁止租户访问系统桶。

手工配置验证节点时执行 `bash deploy/distribution.sh install`，通过可信渠道只传 `distribution.pub`，比对公钥指纹，设置分发目录和公钥变量。省略签名变量，并确认默认私钥路径下没有私钥。打包安装会自动安装依赖、配置随包公钥。无需互传时可直接跳至安装。

### 可选的节点互传

准备独立管理机和至少两个 Worker。每个池、每个可用区使用独立可信的 Dragonfly 集群。安装 Docker、Compose v2、wireguard-tools 和 nftables。安装脚本不会创建 WireGuard 网络。以下示例使用未占用的私网 /24。

| 主机 | wg-osb | AllowedIPs（每个对端单独配置） |
| --- | --- | --- |
| 管理机 | 10.42.0.1/24 | 10.42.0.2/32, 10.42.0.3/32 |
| Worker A | 10.42.0.2/24 | 10.42.0.1/32, 10.42.0.3/32 |
| Worker B | 10.42.0.3/24 | 10.42.0.1/32, 10.42.0.2/32 |

每台主机配置 /etc/wireguard/wg-osb.conf（0600）。使用独立本机密钥和表中的接口地址。为其他每台主机分别配置一个对端，填入已核验的公钥、可达 UDP 端点和各自的 /32。隧道 UDP 端口只向参与节点放通。网段不得与 Docker、管理网或沙箱路由重叠，安装脚本会阻断发往该 /24 却走隧道外的流量。每台主机的 /etc/opensandbox/p2p.env 仅写一行 `MANAGER_IP=10.42.0.1`，更换网段时同步修改所有地址。各机启动隧道并检查去往另一成员的路由，产生流量后确认握手时间。OTHER_TUNNEL_IP 填另一台机器的隧道地址。

```bash
systemctl enable --now wg-quick@wg-osb
ip -4 -o addr show dev wg-osb
ip route get "${OTHER_TUNNEL_IP:?}"
wg show wg-osb latest-handshakes
```

1. 管理机执行 `sudo bash deploy/distribution.sh cluster` 部署管理器、调度器和两个种子节点。手动安装的 Worker 执行 `sudo bash deploy/distribution.sh peer` 部署 dfdaemon。打包安装会自动执行。仅隧道内放通管理机 TCP 65003、8002、4010/4015、4020/4025 和 Worker 的 4000/4005、65112。65001 和 65111 仅限本机。
2. 在参与互传的 Worker 设置 `OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001`。同地域有多个可用区时用 `OPENSANDBOX_DISTRIBUTION_ZONE` 区分，未配置时按地域划分。重启后检查 **镜像分发**。只配置 WireGuard 隧道不会注册对端。

### 安装打包的 Worker

在打包前设置分发目录、公钥和可选的代理、可用区、链路带宽。安装包包含公钥和服务凭据，必须通过受保护的通道传输，禁止打印归档流。打包脚本将标准缓存目录和公钥路径写入 `.state/artifacts.env`。安装脚本自动准备依赖，配置代理时还会启动 dfdaemon。请提前准备隧道和管理机。

快速安装的发行版可在管控机逐台纳管。先替换示例地址并核对 SSH 主机身份。命令会加载 /etc/opensandbox/opensandbox.env。仅需源站时执行 `sudo opensandbox-release worker-add 192.0.2.10 ubuntu`。隧道就绪后如需互传，改用下方命令传入打包参数，避免环境文件中重复配置覆盖这些值。

```bash
sudo env OPENSANDBOX_DRAGONFLY_PROXY=http://127.0.0.1:65001 \
  OPENSANDBOX_DISTRIBUTION_ZONE=zone-a OPENSANDBOX_LINK_MBPS=1000 \
  opensandbox-release worker-add 192.0.2.10 ubuntu
```

使用 Ubuntu 24.04 x86_64、systemd 和 cgroup v2 的 CPU、内存、PID 控制器。SSH 部署流程解包后以 root 执行下列命令。手动安装时依次填入节点 ID、池 ID、Worker 本地端口、本地转发的 PostgreSQL 和 Redis 端口、命名空间、地域。管控机需单独维护隧道。

```bash
cd /opt/opensandbox-worker
bash deploy/worker-install.sh "$NODE" "$POOL" "$PORT" "$PGPORT" "$REDISPORT" "$NAMESPACE" "$REGION"
systemctl is-active opensandbox-worker
journalctl -u opensandbox-worker -n 30 --no-pager
```

## 发布与检查

默认发行版的独立命令除分发配置外还需要 Worker 状态目录和 MinIO 端点。以下为发布机默认端口示例，在 root 终端执行。按实际配置调整，关闭命令跟踪。

```bash
cd /opt/opensandbox/current
set +x
set -a
source /etc/opensandbox/opensandbox.env
set +a
export OPENSANDBOX_STATE=/var/lib/opensandbox/compose-worker
export OPENSANDBOX_ARTIFACT_ENDPOINT=http://127.0.0.1:${OPENSANDBOX_ARTIFACT_PORT:-19000}
export OPENSANDBOX_ARTIFACT_BUCKET=opensandbox
```

已配置签名的发布机处理工作区导入时可以自动发布。若镜像在启用前已导入，可在发布机服务工作目录用已编译的 Rust 程序显式发布。确认 `umoci` 可用且 `.cache/oci/$IMAGE` 中有完整布局。`TEAM_ID` 填镜像所属工作区的准确 ID，`IMAGE` 填导入结果 `imageDigest` 的 64 位小写十六进制值，去掉 `sha256:` 前缀。下方命令计算共享域时不在 ID 后添加换行。

```bash
BIN=./target/debug/opensandbox
SCOPE=$(printf %s "${TEAM_ID:?}" | sha256sum | cut -d' ' -f1)
"$BIN" distribution publish "$SCOPE" "${IMAGE:?}"
"$BIN" distribution verify "$SCOPE" "$IMAGE"
"$BIN" distribution status
```

在目标节点用本机配置重复 `verify` 和 `status`。前者验证签名清单、元数据和哈希树，无需下载所有包。后者列出本地签名清单。两者都无法证明节点已经挂载镜像或下载了全部数据。

`public` 仅用于管理员批准共享的镜像，严禁用它重新发布私有镜像。服务端负责工作区访问控制。共享域哈希用于隔离缓存，无法防御不可信的宿主机管理员。

在打包安装的验证节点上设置相同的 SCOPE 和 IMAGE。保持 SSH 隧道可用，在 root 终端执行以下检查。Worker 使用可信公钥验证 v2 清单中的共享域、镜像、元数据摘要、包长度、摘要和根哈希。公钥要独立于制品桶分发。

```bash
cd /opt/opensandbox-worker
set +x
set -a
source .state/artifacts.env
set +a
export OPENSANDBOX_STATE="$PWD/.state"
./target/debug/opensandbox distribution verify "${SCOPE:?}" "${IMAGE:?}"
./target/debug/opensandbox distribution status
```

## 管理资源池

打开管理台 **镜像分发**（`/admin/distribution`）。admin 和 ops 可查看，仅 admin 可修改。选择目标节点，按共享域和镜像摘要预热，在**分发任务**中核对命令 ID。`queued` 表示已受理。预热成功表示挂载已准备好。等最新上报中 `cachedBytes == bytes`，并核对 `stats.errors` 后，再验证能否脱离源站。

脚本使用 HTTPS 管控地址 BASE 和短期管理员会话 SESSION，关闭 shell 跟踪。安装 jq，从首次响应选择 NODE 和 POOL。最后一次请求保留池内其他字段，将后台比例设为 20，修改前保存并检查原策略。

```bash
api() {
  printf 'x-opensandbox-session: %s\n' "${SESSION:?}" | curl -fsS -H @- -H 'Content-Type: application/json' "$@"
}
url="${BASE:?}/admin/api/distribution"
api "$url" | jq '{pools,nodes,commands}'
body=$(jq -nc --arg image "${IMAGE:?}" --arg scope "${SCOPE:?}" '{action:"preheat",$image,$scope}')
api "$url/nodes/${NODE:?}" -d "$body"
api "$url" | jq '.commands'
api "$url" | jq --arg node "$NODE" --arg scope "$SCOPE" --arg image "$IMAGE" '
  .nodes[] | select(.id == $node) | .stats.images[]?
  | select(.scope == $scope and .image == $image)
  | {image, scope, cachedBytes, bytes, sharedBytes, addedBytes, packIds}'
policy=$(api "$url" | jq -ce --arg id "${POOL:?}" '.pools[] | select(.id==$id) | .policy') &&
  api -X PUT "$url/pools/$POOL" -d "$(jq '.backgroundPercent=20' <<<"$policy")"
```

- POST 仅传 action 为 `stop` 或 `resume`，可持久暂停或恢复后台下载，前台仍可能读取缺失块。`clean` 同时带 image 和 scope 可定向清理，省略两者会请求清理全节点。先排空会话，仍被引用的共享包会保留。
- PUT 会保存完整策略。即使只调整一个字段，也会取代自动选择。若禁止节点互传，应在加入节点前将 `p2p` 和 `uploads` 均设为 `false` 并保存。本机的文件复用仍然生效。

### 节点何时互传

未保存策略时，单节点不开启 P2P。同池同区至少两个 ready 节点的当前实例在近 15 秒内上报了心跳和不同的隧道地址，整个池会自动开启 P2P 和上传，条件消失后自动关闭。直连来源还需同池、心跳和上报均在 15 秒内、允许上传。默认关闭跨区，跨区需要双方同意。直连节点须处于同一私网 /24。seeds 可填同池且不重复的节点 ID，优先考虑这些节点。

缺失数据先查已验证的本机内容，再轮换尝试授权对端。不同窗口可使用不同来源。maxSources 默认 4，允许 1–16，每个窗口最多依次尝试 16 个直连来源。之后仅公共包可尝试 Dragonfly，私有包绕过其缓存。最后由默认开启的 originFallback 控制是否向源站发起 Range 请求。关闭后缺块可能读失败，清单和元数据仍可能访问源站。

直连互传和公共包代理都要求配置 Worker 代理与专用隧道。直连来源须上报同一共享域内已经完整校验的包，双方还需持有引用该包的同一份签名清单。请求绑定双方 Worker 实例、签名清单、路径、字节范围和时间戳。保持时钟偏差在 15 秒内。策略超过 45 秒未刷新，Worker 停止对等传输。回源仍依赖上次的回退配置、PostgreSQL 和对象存储。

### 哪些读取优先？

下表描述本机调度行为。Worker 按进程统计活跃操作，无法把每个 NBD 请求归属到具体沙箱，也不保证严格抢占。

| 优先级 | 场景 | 实际行为 |
| --- | --- | --- |
| P0 | 运行中沙箱等待数据 | call、connect、browser、pause、snapshot 活跃时，后台回填按四分之一预算运行，暂缓新热点预读和主动复制。 |
| P1 | 新沙箱启动 | start 期间后台回填按一半预算运行，若同时有 P0 则按 P0。两类前台读取均绕过回填队列，有直连来源时优先使用 256 KiB 窗口。 |
| P2 | 历史启动热点文件 | 按共享域和镜像在进程内采样，尽力向内核建议预读。最多 64 个文件，每个 1 MiB，总计 8 MiB。OPENSANDBOX_IMAGE_PREFETCH=0 可关闭。 |
| P3 | 后台补齐整包 | 单条限速队列轮流处理各包，每步最多并发读取四个 256 KiB 块。校验和本地切换完成后才共享。 |
| P4 | 预计即将使用的其他模板 | 由缓存规则选择副本。活跃启动、命令和资源压力会暂缓新的主动复制任务，已开始的传输可能继续。没有预测 Agent 下一次使用哪个模板的模型。 |

调度可优先考虑本地缓存、共享包、热点文件和同区来源，队列过长会减分。节点资格、资源池限制和容量准入仍然生效。手工预热单独准备挂载。

### 带宽与压力

- OPENSANDBOX_LINK_MBPS 填 1 至 1000000 的整数。默认按 1000 Mbps 计算，直连上传共用 20%（25 MB/s），maxUploads 默认 8。所有包后台回填共用 30%（37.5 MB/s）。这些是限速预算，实际吞吐取决于负载。前台读取不进入后台队列。未配置带宽时，网络压力采样使用可获得的网卡速率。
- PostgreSQL 协调的全局回源预算默认并发 32 次 Range 请求、512 MiB/s，各节点应统一配置 OPENSANDBOX_ORIGIN_CONCURRENCY 和 OPENSANDBOX_ORIGIN_MIBPS。Dragonfly 独立按守护进程限制上传 64 MB/s、下载 128 MB/s、回源 32 MB/s。Worker 在 wg-osb 上续期 45 秒的 nftables 租约。关闭上传或停止分发，策略生效后其他节点无法再读取本机守护进程的缓存。进程失联后租约到期自动停传，已缓存的文件仍保留在磁盘上。隧道对各分发端口的总流量限速，含协议开销。独立管理机和种子仍可提供各自的公共缓存。
- 公共包代理规则将 schedulingPolicy 设为 always。默认 auto 模式下，4 MiB 的范围请求可能绕过调度器。升级后在每个已排空的 Worker 上重新执行 deploy/distribution.sh peer，更新规则和防火墙。不要把端口暴露到共享网络。
- 命令持续排队时查看 effective.reasons。手动暂停、排空、内存压力、迁移、CPU 达 80%、网络达 75%、磁盘容量使用率或 I/O 忙碌度达 80%，均可暂停后台回填、预热和节点互传。前台读仍可能需要回源。容量压力可触发清理，仅 I/O 忙不会触发清理。resume 只解除手动暂停。

## 读取链路与故障恢复

发布机通过 ComposeFS 元数据将文件路径关联到内容哈希，在同一共享域复用已有包，将新增内容写入只读 EROFS 包。在 `distribution/v2/<scope>/` 下先上传对象，最后发布签名清单。OverlayFS 把元数据和包内容关联起来，dm-verity 按签名中的根哈希校验块。dm-clone 从只读 NBD 源向本机复制缺失区域。Worker 通过回环地址处理 Range 请求，可在后台补齐剩余数据。沙箱写入仍相互隔离。

### 验证增量构建

在同一发布机、同一共享域只改一个文件并发布第二版。让同一节点保留两版，比较 `nodes[].stats.images[].packIds`，详见[清单对比示例](implementation/distribution.zh-CN.md)。复用要求发布机上的数据包、索引和哈希树仍可校验。即使只改一个字节，整个文件的内容摘要也会变化。未变对象可复用整个旧包，即使包中有些字节已不再需要。构建器以 2 GiB 为目标分组，单个超大文件可独占一个包。为满足 256 包上限，可能重新合并复用收益较小的对象。

- sharedBytes 统计多个本地清单引用的整包字节。addedBytes 统计当前未共享的包字节。要计算从 A 到 B 的增量，用两份清单求出仅 B 引用的包 ID，再按清单中的包大小求和。
- rawBytes 按包引用累计，uniqueBytes 在各自范围内去重，physicalBytes 统计已回填字节，allocatedBytes 根据包数据占用的磁盘块估算。每个镜像的 OCI 布局、元数据、哈希树和守护进程缓存都不计入这些指标。
- queue 统计未完成包数。最终校验时 cachedBytes 可能比 bytes 少 4096。等待两者相等并在 stats.packs 核对包 ID。hotBytes 统计内核接受的预读建议字节，hotCachedBytes 仅在完整缓存时计入这部分字节，两者都不能证明热点仍驻留内存。
- mountMs 记录挂载准备时间，coldMs 和 warmMs 是按进程内历史区分的 Worker 启动样本。客户端首次有效输出耗时单独记录。

### 核对传输量

对同一 Worker 实例连续取两次快照求差，进程重启会重置计数。这些计数是应用层字节，无法直接换算网卡流量。

| 计数器 | 统计范围 |
| --- | --- |
| originBytes | 直接从源站收到的包数据 Range 载荷。 |
| verityBytes | Worker 传输服务运行时，以 2 MiB 分段获取至少 4 MiB 的哈希树，最多六段同时在途。接收后即累计，早于最终摘要校验。排除较小的树、元数据、清单、本地复用和独立 CLI 验证。 |
| peerBytes / dragonflyBytes | 直连对端载荷 / 代理载荷。代理可能使用本地缓存、其他守护进程或源站，不能与 originBytes 简单相加估算源站账单。 |
| downloadBytes / uploadBytes | 新填充的读窗口 / 直连上传字节。uploadBps、downloadBps 单位为字节每秒。排查重试时查看 peerStats、windowHits、windowMisses、invalidBlocks。 |
| hydrationBytes | 后台复制写入量，重复写入可能再次计数。进度看 cachedBytes。 |

验证节点互传时，先让 A 完整缓存一个包并等到上报。选择缺该包的 B，在同一共享域使用相同镜像。记录计数，执行预热和示例，比较 B 的 peerBytes 和 A 的 uploadBytes 增量。增量为零可能是本地复用、对端不符合条件或发生回退。验证源站离线要补齐所需的全部包，若重启宿主机还需补齐启动镜像。

### 演练源站离线

**未补齐时怎么办？** 如果所有来源都不可用，应用仍可使用本机已有的数据。读取尚未到达的内容可能报 I/O 错误。恢复可用来源后，从应用重试失败的读取，校验结果再继续。平台不会用零填充代替缺失内容，也不会自动重放应用命令。仅当全部所需包完成校验，才把这个版本当作离线可用。

在隔离节点上确认签名清单、元数据、哈希树和全部所需包都已在本地。验证镜像并等待缓存完整。保持管控服务可用，隔离镜像源站和对端，新建沙箱重复 Python 测试。该实验只覆盖所选镜像，其他模板、导入、检查点和外部依赖仍可能需要联网。

重启后 Worker 根据本地签名清单重新注册来源，并按持久化位图续传。status 中有记录仅能确认本地清单存在。本地没有匹配清单，且工作区和公共域索引均缺失（HTTP 404）时，可使用[常规加载路径](lazy.zh-CN.md)。验签失败、范围或摘要不符及源站请求异常会报错，应恢复可信公钥和匹配的制品后重试。

### 故障定位

- **磁盘不足**。先暂停后台任务并停止新调度。检查缓存所在文件系统的剩余空间和 inode。新包预留失败会回收本包新申请的文件，保留已有有效断点。容量压力下每轮最多尝试回收一个无引用镜像，跳过近 120 秒修改过的清单，保护默认和桌面镜像。手动清理可能删除闲置默认镜像，应优先按共享域和摘要定向清理。活跃会话、共享包和并发挂载可能阻止空间释放。
- **克隆进度停滞**。检查 `dmsetup status`、`journalctl -k` 和 Worker 日志。巡检可尝试重新连接断开的 NBD 只读源。无空闲 NBD 设备时清理未使用镜像或扩容。禁止强制断开、删除位图或在线卸载模块。若持续报损坏，排空节点，恢复可信内容后重试。
- **意外走 OCI**。检查服务环境、签名索引及安装脚本 check 结果。未启用、宿主机能力预检未通过或无清单时，可走[常规加载路径](lazy.zh-CN.md)。选中签名镜像后，若挂载失败，准备过程会中止。缺少 /dev/nbd255 时安装后安排重启，禁止在线卸载在用设备。
- **签名或读取错误**。隔离节点，核对公钥指纹、范围与摘要。检查源站对象和内核日志。恢复可信对象后清理未使用的副本并重新预热，禁止绕过校验或手动删除挂载中的文件。
- **读取变慢或停滞**。检查上报时间、队列、剩余磁盘、WireGuard 握手、dfdaemon 和源站 Range 访问。比较 peerBytes（直连）、originBytes 和 dragonflyBytes 的增量。代理字节包含缓存流量，不能据此判定命中远端节点。重启后用 status 和新沙箱的真实命令确认恢复。回退时先排空，取消分发目录和代理变量，重启并验证 OCI 可读后再恢复调度。
