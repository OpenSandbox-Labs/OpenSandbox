# 生产运维手册

[文档首页](../README.zh-CN.md) · [English](README.md)

Compose 发行版请使用[发行版运维命令](../quickstart.zh-CN.md#日常操作与排障)。下文 `./opensandbox` 命令适用于原生安装。在已安装服务的 Linux 主机仓库根目录执行，沿用部署时的状态目录、命名空间和端口。示例使用宿主机默认值。容器部署先核对 [Compose 映射](../compose.zh-CN.md)。

## 每班巡检

```sh
sudo ./opensandbox status
curl -fsS http://127.0.0.1:18789/controlz
curl -fsS http://127.0.0.1:18789/readyz
curl -fsS http://127.0.0.1:19090/api/v1/targets
curl -fsS http://127.0.0.1:19090/api/v1/alerts
df -h /
df -i /
```

逐条检查退出码。controlz 失败先查 API 和数据库。仅 readyz 失败时查执行节点注册、心跳和池连通性。[高可用示例](../ha.zh-CN.md) 本身没有执行节点。用测试租户创建沙箱、执行命令、写入并读回文件，最后删除沙箱。记录时间、请求 ID 和受影响的资源池。

## 监控和告警

[宿主机监控](../../deploy/monitor.sh) 只对受信网络开放。Grafana 使用 13000、Prometheus 19090、Alertmanager 19093、主机采集器 19100、服务采集器 19101。两个采集器均提供 /metrics。看板没有异常时也要检查抓取目标和最近错误。

每 5 秒评估[告警规则](../../deploy/monitor/rules.yml)，持续时间按各条规则执行。[Alertmanager](../../deploy/monitor/alertmanager.yml) 将触发和恢复事件发给 /internal/alerts。路由变更后核对两种事件并确认接收人实际收到通知。另用外部探针覆盖整机中断。

- 缺样或采集失败时查依赖和状态目录中的 monitor-logs。缺样按未知处理。`OpenSandboxOncallDeliveryFailed` 触发时用备用渠道通知并检查重试。
- `OpenSandboxWorkerStale` 表示心跳超过 15 秒。接管前查进程、网络和所有权锁。仅凭心跳超时无法判断旧节点是否停止。
- 采集窗口内 429 至少 5 次或 5xx 至少 3 次时，检查配额、队列和依赖。写入结果未知时先按请求 ID 核实再重试。

## 每周容量复核

按池对照水位阈值核查 CPU、内存、磁盘和并发槽位峰值。按少一台节点且集中唤醒估算余量。reservePercent 限制新建和预热，唤醒和扩容可使用预留资源。物理可用内存和并发槽位仍需单独核对。

可用内存低于 10%、根盘剩余低于 5% 或节点可用空间低于 768 MiB 时排查。单独检查卷和检查点挂载盘。减少预热、补充节点或扩盘，保留使用中的检查点链。

出现节点内存告警时，按[节点内存压力与自动迁移](../pressure-management.zh-CN.md)核对触发水位、空闲候选、目标预留和最终归属。迁移可中断连接。先检查命令结果，再决定是否重试。

## 安全维护节点

1. 管理员按[调度接口示例](../scheduling.zh-CN.md)探测资源池，确认余量，清点卷和快照，读取最新 revision。
2. 调用 `POST /admin/api/nodes/{node}/drain`，传入 revision、值为完整节点 ID 的 confirm 和原因。核对已暂停、跳过和失败的实例。等后台任务结束，刷新版本后重试。仍有运行任务时禁止下线。
3. 暂停时可以上传检查点，会话归属仍在原节点。本机恢复需保留原盘。退役主机前确认远端检查点完整、恢复密钥匹配、目标节点同池且挂载可访问。恢复路径未验证就推迟下线。
4. 重启后核对注册、池连通性和存储。调用 `PATCH /admin/api/nodes/{node}`，提交最新 revision、mode 为 ready 和原因。核对恢复后的文件、进程状态及新实例调度。

## 备份与恢复

按可接受的数据损失设置频率，每天检查异机副本。[备份脚本](../../deploy/recovery/postgres.sh) 仅支持本机托管的 Compose 依赖项目和默认 opensandbox 库。归档放在受保护的存储上，仅使用可信副本。仅演练或恢复时执行 restore。

```sh
archive="/var/backups/opensandbox-$(date -u +%Y%m%dT%H%M%SZ)"
sudo bash deploy/recovery/postgres.sh backup "$archive"
```

以下命令只在隔离恢复演练中运行。先确认 `$archive` 指向本次要验证的备份。

```sh
sudo bash deploy/recovery/postgres.sh restore "$archive"
```

归档只覆盖一个 schema。恢复时检查目录属主和权限 0700、校验和、命名空间及 session.key 指纹。脚本新建 `opensandbox_restore_*` 数据库，重置心跳并打印库名。流量仍指向原库。

密钥单独加密备份。另存配置、模板、工作盘、卷和完整[检查点链](../incremental.zh-CN.md)。为便于[恢复镜像](../distribution.zh-CN.md#升级已有资源池)，请保护发布节点的签名私钥，保留签名清单、元数据、校验树和内容包。仅恢复镜像无法还原沙箱内的写入。归档不含 Redis、外部文件或 WAL。外部 PostgreSQL 或按时间点恢复使用数据库原生备份及 WAL 保留机制。协调各存储写入以保证恢复点一致。

隔离验证租户边界、行数、额度、新租约、文件和进程续跑。记录实际损失和恢复耗时。切换前隔离旧写入方，对账恢复点之后的写入，统一切换所有副本。验收前保留并隔离旧库。

## 升级与回滚

1. 保存提交或镜像摘要、制品、配置和数据库版本。在恢复副本上验证迁移和向后兼容性，发布前备份。
2. 排空节点，将受影响 API 摘流。手动源码部署在目标版本运行 `sudo ./opensandbox restart`。systemd 部署先安装已验证的二进制，再运行 `sudo ./opensandbox systemd restart`。单机安排停机窗口。
3. 重做巡检并验证检查点恢复。仅在混合版本兼容时逐个升级。就绪失败、错误率上升或状态不一致时停止发布。
4. 数据兼容时恢复旧制品和配置，重启并复检后再恢复流量。迁移不兼容时冻结写入，按已演练的恢复方案处理。切换前确认可接受的数据损失。
