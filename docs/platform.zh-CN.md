# 沙箱运维

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](platform.md)

本机安装脚本启动一个 gVisor Worker。以下选项可独立配置。改动在线环境前，请先在隔离工作区执行对应检查。

## 网络访问

[网络策略](networking.zh-CN.md)介绍原生 TCP 和 UDP、DNS 域、带宽和连接限制及 HTTP 凭证注入。直连套接字绕过凭证代理，请将需要注入凭证的目标排除在直连白名单之外。

在工作区内开放只读 HTTP 服务时，两个沙箱的 `network.workspaceServices` 都要设为 `true`。将服务端口加入目标的 `network.allowedPorts`。通过内置 HTTP 代理 GET `http://services.sandbox.internal/` 查询当前工作区目录，再 GET `http://<sandboxID>.sandbox.internal:<port>/path` 访问运行中的服务。响应最多 1 MiB，限时 15 秒。名称仅在 HTTP 代理中解析，不提供通用 DNS 服务。参见[私有服务测试](../tests/private-network.mjs)。

## 模板和客户端

使用[原生 SDK](../sdk/README.zh-CN.md) 连接本地服务或远端 HTTPS 地址。[编程](../examples/coding_agent.py)和[浏览器](../examples/browser_agent.py)示例共用同一 API。工作区可在控制台分享配方，同时保留环境变量、私有镜像和卷的私密性。导入配方并启动测试会话后，可让部分新会话使用候选版本。指定固定版本可绕过灰度分配。[灰度测试](../tests/catalog-rollout.mjs)验证撤回与隔离。

私有镜像请走[工作区导入流程](docker-images.zh-CN.md)。管理员命令 `sudo ./opensandbox template-import --rootfs /absolute/path/to/layout example linux/amd64` 仅用于获准公开使用的可信 OCI 布局。该命令会登记节点公共别名，在已配置的[镜像发布节点](distribution.zh-CN.md)上使用 `public` 范围。导入时加入客体运行时并保留原镜像命令。应用以非特权用户运行，退出后客体仍继续运行。[配方目录](../deploy/templates/)提供 Dockerfile。

[隔离构建](template-builds.zh-CN.md)需要专用 rootless 构建器以及可用的扫描和签名流程。为 API 和消费进程设置 `OPENSANDBOX_ONLINE_BUILD=1`，并将 `OPENSANDBOX_BUILD_BASE` 固定到镜像摘要。在已配置这些变量的服务端安装目录，以 root 单独运行 `./opensandbox template-builder`。在线任务只接受受限 Dockerfile 和文本文件，不接受任意宿主构建上下文。扫描失败会阻止发布。

## 检查点与维护

配置共享制品端点和桶。同一恢复池内，各 Worker 的 `OPENSANDBOX_RECOVERY_KEY_FILE` 都要指向密钥文件的绝对路径。各文件须包含相同的 64 个十六进制字符。文件须归 Worker 运行用户所有，且仅该用户可访问。镜像签名密钥和桶凭证不能代替恢复密钥。设置 `OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS=300` 可每五分钟请求一次恢复点，最短间隔 30 秒。采集时会短暂暂停会话，任务繁忙则延后。最多保留三个恢复点。将 `OPENSANDBOX_ARCHIVE_AFTER_SECONDS` 设为正值可在长时间暂停后清理已验证的本地缓存。远端检查点仍随会话过期。

管理员可参照[恢复示例](../tests/recovery-points.mjs)采集恢复点、按 Unix 时间选择保留点或在排空 Worker 时迁移。迁移会暂停实例并在合格的新 Worker 上恢复，需要空闲容量、兼容资源和相同恢复域。外部挂载或依赖节点本地输入的会话不参与迁移。恢复会丢失所选时间点之后的更改。禁止重放结果未知的写入。PostgreSQL 租约限制并发归属，无法关闭失联主机。

将 `OPENSANDBOX_JUICEFS_ROOT` 指向每个 Worker 上已有的 JuiceFS 绝对挂载路径。卷仍限定在单个节点且只有一个所有者。[存储测试](../tests/juicefs.sh)在支持 reflink 的文件系统上验证重新挂载和经过认证的检查点克隆。快照配额按逻辑 MiB 计算，与物理去重无关。在线制品回收只处理过期的孤立快照对象，共享块仍需[离线回收](incremental.zh-CN.md)。

## 调度和弹性

指定资源池时，API 直接通过 PostgreSQL 的 `pool_by_node` 索引查询池内成员。跨池选址时，API 使用地域和镜像的本地 Roaring 位图缩小候选范围。每两秒读取增量心跳刷新候选，每 30 秒全量核对。准入前由 PostgreSQL 加锁并重新核验预留。缺少索引或候选耗尽时回退到数据库查询。[调度指南](scheduling.zh-CN.md)介绍分配和压实策略。

运营人员可按池分别设置 CPU、内存和磁盘超卖上限。各资源的 PSI 从 60% 升至 90% 时，对应资源的新准入超卖额度线性降至零。内存还受[压力分级](pressure-management.zh-CN.md)限制。达到停调线时拒绝新增负载，允许按策略迁移或暂停符合条件的空闲会话。Worker 独立应用[本地伸缩阈值](../src/resize.rs)和冷却期。

资源池视图显示未来五分钟预测、有效上限及相对配置上限节省的累计 CPU 核时和 GiB 时。该差值不折算金额。Exporter 可通过 HTTPS 向 `OPENSANDBOX_WORKER_PROVIDER_URL` 发送容量请求，可选用 `OPENSANDBOX_WORKER_PROVIDER_TOKEN` 认证。供应方须去重、重新核对容量和排空状态，并实际创建或释放资源。平台不会自行购买机器。

## Worker 身份

在 API 和 Worker 环境中将 `OPENSANDBOX_WORKER_MTLS` 设为目录或符号链接。`ca.pem` 存放专用 CA 证书包。API 客户端从 `client.pem` 读取客户端证书链和私钥。Worker 读取 `server.pem` 和 `server.key`。服务端 SAN 需包含登记的 DNS 名称或 IP。本机 CLI 就绪检查还需要客户端身份和回环地址 SAN。私钥仅允许所属服务读取。

滚动轮换时先发布新旧两个 CA 根证书，再轮换叶证书及密钥，最后移除旧根证书。每一步都原子替换目录符号链接。新连接加载变更，已有隧道可沿用旧身份直到结束。禁止将私钥发送到沙箱。参见[轮换测试](../tests/worker-mtls.sh)。

## 事件分区与可用性

事件历史默认使用 16 个本地 PostgreSQL 分区。可用 16 至 31 号桶隔离热点工作区。其他表保留在管控数据库。使用远端事件分区时，先初始化[目标库](../deploy/shards/remote.sql)，再在源库配置 postgres_fdw、验证 TLS 的远端服务和最小权限用户映射。在维护窗口执行 [attach.sql](../deploy/shards/attach.sql)，脚本会锁定父表并要求目标为空。

在工作区 schema 下逐条使用独立事务执行，替换示例工作区 ID。切换时会核验行内容，完成前持续双写。需要恢复原路由时，用 rollback 替换 finish。复制及验证可能阻塞该工作区写入，远端故障可能影响聚合查询。FDW 不提供分布式两阶段提交。

```sql
SELECT move_events('workspace-id','start',16);
SELECT move_events('workspace-id','copy');
SELECT move_events('workspace-id','verify');
SELECT move_events('workspace-id','switch');
SELECT move_events('workspace-id','finish');
```

运行 `bash tests/event-shards-fdw.sh` 在两个一次性 PostgreSQL 服务上演练。另见[双副本部署](ha.zh-CN.md)和[长时间并发测试](endurance.zh-CN.md)。
