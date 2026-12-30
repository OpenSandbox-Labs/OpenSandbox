# OpenSandbox 排障手册

[文档目录](../README.zh-CN.md) · [English](README.md)

[Compose 发行版](../quickstart.zh-CN.md)请在 Linux 宿主机的 `/opt/opensandbox/current` 目录执行 Docker 命令，沿用部署时的环境变量和 Docker 权限。[源码安装](../deployment/README.zh-CN.md)使用对应仓库根目录。示例使用默认回环端口，改过端口请替换。同一组端口只运行一套部署。

## 1. 控制台打不开或创建失败

```bash
base=http://127.0.0.1:18789
for path in controlz readyz; do
  curl -q --noproxy '*' -sS --max-time 10 -w '\n%{http_code}\n' "$base/$path"
done
sudo ss -ltnp | grep -E ':(18789|15432|16379|19000) '
```

- 连接被拒或 HTTP 000 表示没有收到 HTTP 响应。先确认监听地址和端口归属，避免重复启动。宿主机正常时，重连 [SSH 隧道](../quickstart.zh-CN.md)，再从电脑本地重试。
- controlz 返回 HTTP 错误，按下文检查 API、PostgreSQL 和 Redis。只有 readyz 失败且 controlz 显示零个 Worker 时，先恢复 Worker。
- 重跑两个探针。预期均为 HTTP 200，status 为 ready，postgres 和 redis 为 up，workers 大于零。仍需验证实际调度和执行。

## 2. 原生安装中断或 Worker 离线

```bash
uname -m
cat /sys/fs/cgroup/cgroup.controllers
df -h . /var/lib
df -i .
sudo ./opensandbox status
sudo ./opensandbox doctor
sudo find .state/runs -name '*.log' -type f
```

使用带 systemd 和 cgroup v2 的 Ubuntu 24.04 x86-64。缺少 cpu、memory 或 pids 时先修复宿主机。磁盘空间或 inode 用尽时先释放容量。用 sudo tail -n 80 在本机查看对应角色和端口的最新日志。缺少 runsc 或客户机根文件系统说明构建不完整。安装中断后重跑 sudo bash install.sh。已安装但停止时执行 sudo ./opensandbox up。先跑 doctor，再用 sudo ./opensandbox smoke 验证真实沙箱。

## 3. Compose 已启动但没有 Worker，或制品读写失败

```bash
docker compose version
docker compose ps -a
docker compose logs --since 10m --tail 80 api pg redis init-config init-artifacts minio
curl -sS -o /dev/null -w '%{http_code}\n' http://127.0.0.1:19000/minio/health/ready
```

使用 Compose v2.40 及以上版本。init-config 和 init-artifacts 退出码为 0 属正常。异常退出时先查最先失败的服务，修复端口冲突或卷访问错误后执行 docker compose up -d --wait。保留数据卷。MinIO 就绪检查应返回 200，匿名列举存储桶返回 403 属正常。鉴权读写失败时核对 API 和 Worker 的端点及桶名，保持桶私有。

发行版先执行 `sudo systemctl status opensandbox-compose-worker.service` 和 `sudo journalctl -u opensandbox-compose-worker.service -n 100`。只有源码部署才需要在单独终端运行下方前台 Worker。

```bash
sudo bash install.sh compose-worker
```

重跑第 1 节。有同版本源码时，可从源码目录执行 `bash tests/compose.sh`，再跑 [SDK 示例](../quickstart.zh-CN.md#运行-sdk-示例)。存储故障还要复测原先失败的模板或快照操作。

在[镜像分发](../distribution.zh-CN.md)的 Worker 最新报告中核对镜像摘要和共享域。`lazy` 模式下首命令成功后仍可能缺块。缺签名或挂载失败会阻止启动。请在发布机上[迁移旧镜像](../distribution.zh-CN.md#升级已有资源池)。遇到签名、摘要或 I/O 错误时，核对受信验签公钥和源站对象后再重试，保持校验开启。

## 4. 已就绪但请求失败或卡住

已有沙箱可用[实时诊断](../diagnostics.zh-CN.md)。私下配置 OPENSANDBOX_URL、E2B_API_KEY 和 SID，在同版本源码目录按诊断文档构建客户端。

```bash
client/target/debug/opensandboxctl diagnostics "$SID" --count 3 --interval 2
curl -fsS http://127.0.0.1:19101/metrics |
  grep -E '^opensandbox_(pool_saturated|pool_missing_samples|quota_max_ratio|request_stage_ms|lifecycle_ms)'
```

- **401/403** 核对 SDK 地址、工作区和密钥权限。诊断需要读取和执行权限。使用对应工作区的最小权限密钥重试，确认能读取目标。
- **创建被拒** 对照报错检查工作区配额、[资源池](../scheduling.zh-CN.md)成员、排空状态和限制。缺少采样时先查监控采集，再判断是否饱和。释放闲置容量或改选可用池，验证一次创建和命令执行。
- **进程或资源为空** 先看 state 和 sleepMode。暂停或浅休眠时返回 null 属正常，采样不会唤醒沙箱。需要继续任务时主动恢复，检查新采样时间和命令输出。请求慢时对照故障时段的阶段和生命周期耗时 p95。
- **出网超时** 默认只允许回环访问。检查网络模式、近期事件和排队时间。隔离和透明模式下代理计数为空属正常。按[网络策略](../networking.zh-CN.md)修正具体目标或限速，再从沙箱内重试原目标。

## 5. 暂停后连接失败或状态不符

记录沙箱 ID 和响应头 `x-request-id`，打开管理员控制台的**沙箱排查**和**事件与审计**。按时间核对暂停、节点变更和恢复操作。始终使用原沙箱 ID 排查。

| 现象 | 检查与处理 | 恢复验证 |
| --- | --- | --- |
| 状态是 `running`，命令没有继续 | 检查 `sleepMode=light` 和自动唤醒设置。手动连接原实例。原节点已丢失时，浅休眠本身没有恢复点。 | 确认浅休眠标记消失，读取之前的解释器变量。 |
| 文件存在，解释器变量消失 | `filesystem` 暂停后，显式连接只会恢复工作盘。需要进程状态时，在支持内存检查点的网络模式下使用 `full`。 | 重新写入前，分别核对原文件内容和内存变量。 |
| 完整恢复被拒绝 | 按顺序排查池容量和并发额度、镜像摘要、挂载卷、检查点对象及恢复密钥。保留原始恢复点，不要清空缓存或手工删除分块。 | 修复缺失依赖后重新连接同一 ID。核对工作盘和进程，再单独验证外部卷与连接。 |

详见[会话运行机制](../implementation/runtime.zh-CN.md)和[备份与恢复](../operations/README.zh-CN.md#备份与恢复)。

## 6. 图表缺失与故障取证

在宿主机打开 http://127.0.0.1:19090/targets。Compose 检查四个采集目标和最近错误。恢复异常的导出器或监听端口，确认下一次采集成功且指标恢复。缺数据不能视为零负载。

记录 UTC 时间（`date -u`）、当前发行版（`sudo opensandbox-release check`）或源码版本（`git rev-parse HEAD`）、部署方式、失败操作、HTTP 状态码、请求 ID、探针结果和故障前后的脱敏日志片段。附上复测结果。移除租户标识、访问目标和请求内容。不要附带 .state、环境变量转储、登录链接、请求头、密钥或原始日志。
