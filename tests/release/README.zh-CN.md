# 发布验收

[返回首页](../../README.zh-CN.md) · [English](README.md)

主回归使用一次性密钥和独立缓存，在 Linux 实测本地签名挂载、受信迁移、增量拉取及损坏拒绝。增量用例使用回环 HTTP 对象存储模拟器。基准一致性检查只复核留存数据。四台主机的故障与离线读取见[镜像分发专项验收](../distribution/README.zh-CN.md)。

[控制台](../../docs/quickstart.zh-CN.md)在浏览器语言为中文时默认显示简体中文，其他语言默认显示英文。手动切换后以所选语言为准。用户手册链接打开对应语言的官网文档。

每行 TSV 定义一项验收条件，按文件名划分模块。五列以制表符分隔，依次为子模块、功能点、操作与预期结果、测试阶段和必需的日志文本。中文清单用于桌面验收。一个场景可验证多项条件。

在专用 Linux 测试环境启动数据库和 Redis 后执行回归。测试会中断服务并验证数据恢复，请使用可销毁的独立环境。并行运行时分别使用独立状态目录。

```sh
# 构建发行包中的控制程序，将 runsc 互操作检查纳入回归。
bash deploy/build-control.sh
sudo env OPENSANDBOX_TEST_COMMIT="$(git rev-parse HEAD)" ./opensandbox test
# 将 RUN_ID 设为本次回归的运行目录名。
node tests/release/report.mjs ".cache/runs/${RUN_ID:?}" .cache/acceptance
```

在本机打开生成的 HTML，可按模块、文本或未解决结果筛选。CSV 包含相同的行。两者都不包含原始日志，请私下保留原始运行目录。执行中也可生成报告。全量清单或主回归没有全部通过时，生成器返回非零退出码，方便定位未通过项。

## 证据规则

- 主回归输出一份汇总及各阶段日志。阶段通过后，还需匹配该行指定的成功文本。仅当脚本成功退出就能证明全部断言已执行时，才使用特殊标记 `@exit`。
- 短横线表示缺少独立测试或环境。跳过不计为通过。确认验收前，用可复现的阶段和断言替换两处短横线。
- 补充测试写入与 tests/all.sh 阶段行格式一致的 `*.summary` 和配套的 `<stage>.log`。每轮使用同一版本和空报告目录。保留失败记录，修复后另起一轮复测。
- 每项勾选都要有实测证据。发版前通过本版专项验收、主回归和候选提交的 CI，发布说明列出未验证项。

## 补充测试

| 范围 | 入口 |
| --- | --- |
| 原生网络 | tests/accept.sh transparent、tests/outbound、tests/private-network.mjs |
| 构建与分发 | tests/template-gvisor.sh、tests/template-isolated.sh、tests/template-attest.sh、tests/registry-minio.sh lazy-sdk |
| 存储 | tests/juicefs.sh、tests/gc-live.sh、tests/gc-live.sh minio-data、tests/compose-artifacts.mjs |
| 恢复 | tests/worker-takeover.sh、tests/auto-takeover.sh、tests/worker-artifacts.sh、tests/worker-artifacts.sh offline（`worker-artifacts-offline`） |
| 高可用 | tests/ha.sh、tests/redis-sentinel.sh、tests/event-shards-fdw.sh |
| 开发者工具 | tests/accept.sh manual、tests/vscode-host.cjs |

单机主回归使用 `local` 模式，无需 NBD。在已配置 NBD 和 dm-clone 的专用主机上，运行主回归时传入 `LAZY_SDK_TEST=s3 LAZY_ROUNDS=5`，可追加 `lazy-sdk` 阶段。该阶段用同机双 Worker 和独立 MinIO，保留已启动的基础系统，每轮清空目标节点的私有应用缓存，核对 E2B 首条命令返回的文件摘要和应用包的实际 Range 响应字节数。

前置条件见[沙箱运维](../../docs/platform.zh-CN.md)。同机双 Worker 测试不能验证物理主机故障。在线垃圾回收测试使用真实 PostgreSQL 和 MinIO，将测试时钟快进 25 小时。生产 CLI 始终使用系统时钟。SMTP 回环测试无法证明公网邮件投递成功。

## 外部环境验收

这些检查需要独立的测试资源。每项成功后将日志和阶段摘要放在同一轮的报告目录，保留失败尝试供排查。

- **gmail-live**。在独立部署上配置 Gmail 发件人，使用受控收件地址从登录页申请验证码。核对发信时间、收件地址和邮件主题，由收件人或收件箱记录确认到达后，才能记录 `PASS Gmail 验证码投递且收件箱已确认`。只记录时间和确认方式，不保存验证码。测试命名空间使用本地回环邮件，不能用于此项。
- **ssh-fleet**。准备一台可销毁的 Ubuntu Worker，独立核对地址和主机指纹。将含 `ip`、`port`、`username`、`password` 的 JSON 放在仓库外，权限设为 0600。将 `OPENSANDBOX_SSH_FILE` 指向该文件，`OPENSANDBOX_DISPOSABLE_SSH_IP` 设置为核对过的 IPv4 地址，执行 `bash tests/accept.sh ssh-fleet`。测试会安装服务、暂停调度并断开测试隧道。完成所有演练后销毁临时主机和凭据。
- **resource-density**。在两个独立验收空间复现[单机密度](../../docs/benchmarks.zh-CN.md)的一小时测试，保留两份 JSON 和逐次采样。执行 `node tests/release/density.mjs "$IDLE" "$LIGHT"`，用退出状态和日志共同确认。
- **pressure-physical**。准备与下方断电演练相同的独立主机和输入，先执行 `PRESSURE_ROUNDS=10 bash tests/physical-takeover.sh pressure`。不需要关机。保存运行日志和 `pressure-physical.json`，单机双进程结果不得替代。
- **physical-takeover**。在不同故障域准备两台专用主机。将源实例 ID、IPv4、SSH 私钥、已核对的主机公钥记录和目标实例 ID 依次写入目标机的 `.cache/physical-input/{source.id,source.ip,source.key,known_hosts,target.id}`，仅限操作者访问。SSH 演练后运行 `bash tests/physical-takeover.sh`。脚本启动独立对象存储，源机只持公钥，从空目录获取并挂载已签名的基础镜像。收到 `.cache/physical-<源实例 ID>/` 里的停机或开机请求时，先核对临时资源清单，再通过云端操作对应实例，确认状态到达后将对应的 `.request` 复制为 `.ack`。模拟故障不得确认。

## 启动性能回归

Compose 冒烟通过后，CI 在已安装的服务上运行 [SDK 压测](../../docs/benchmarks.zh-CN.md)。保留首轮，不清缓存，PR 和发布均串行跑 12 轮。可从 startup-report 制品或发布附件下载 `startup.json`。摘要会检查最近的其他稳定版，配置匹配时对比各阶段中位数。此样本量下 p99 等于最大值。任一阶段中位数同时上升超过 35% 和 50 ms 会阻止镜像和 Worker 发布，任一轮执行或清理失败会阻断发布流程。
