# 发布验收

[返回首页](../../README.zh-CN.md) · [English](README.md)

[控制台和内置手册](../../docs/quickstart.zh-CN.md)在浏览器语言为中文时默认显示简体中文，其他语言默认显示英文。手动切换后以所选语言为准。

每行 TSV 定义一项验收条件，按文件名划分模块。五列以制表符分隔，依次为子模块、功能点、操作与预期结果、测试阶段和必需的日志文本。中文清单用于桌面验收。一个场景可验证多项条件。

在专用 Linux 测试环境启动数据库和 Redis 后执行回归。测试会中断服务并验证数据恢复，请使用可销毁的独立环境。并行运行时分别使用独立状态目录。

```sh
sudo env OPENSANDBOX_TEST_COMMIT="$(git rev-parse HEAD)" ./opensandbox test
# 将 RUN_ID 设为本次回归的运行目录名。
node tests/release/report.mjs ".cache/runs/${RUN_ID:?}" .cache/acceptance
```

在本机打开生成的 HTML，可按模块、文本或未解决结果筛选。CSV 包含相同的行。两者都不包含原始日志，请私下保留原始运行目录。执行中也可生成报告，只要仍有待完成的发布检查，生成器就会返回非零退出码。

## 证据规则

- 主回归输出一份汇总及各阶段日志。阶段通过后，还需匹配该行指定的成功文本。仅当脚本成功退出就能证明全部断言已执行时，才使用特殊标记 `@exit`。
- 短横线表示缺少独立测试或环境。跳过不计为通过。确认验收前，用可复现的阶段和断言替换两处短横线。
- 补充测试写入与 tests/all.sh 阶段行格式一致的 `*.summary` 和配套的 `<stage>.log`。每轮使用同一版本和空报告目录。保留失败记录，修复后另起一轮复测。
- 72 小时检查从报告目录读取一份长时间测试 JSON，要求运行完整、样本非空、持续至少 259200 秒且可用性达到 99.90%。只覆盖就绪和列表接口。
- 勾选仅记录对应条件已有证据。发布还要求完整回归通过、隔离的物理故障切换、已声明的部署配置验证及候选版本 CI 通过。不得依据部分报告打发布标签。

## 补充测试

| 范围 | 入口 |
| --- | --- |
| 原生网络 | tests/accept.sh transparent、tests/outbound、tests/private-network.mjs |
| 构建与分发 | tests/template-gvisor.sh、tests/template-isolated.sh、tests/template-attest.sh、tests/incremental-image.mjs、tests/lazy-image.sh |
| 存储 | tests/juicefs.sh、tests/gc-live.sh、tests/gc-live.sh minio-data、tests/compose-artifacts.mjs |
| 恢复 | tests/worker-takeover.sh、tests/auto-takeover.sh、tests/worker-artifacts.sh |
| 高可用 | tests/ha.sh、tests/redis-sentinel.sh、tests/event-shards-fdw.sh |
| 开发者工具 | tests/accept.sh manual、tests/vscode-host.cjs |
| 长时间并发 | [负载与阈值](../../docs/endurance.zh-CN.md) |

前置条件见[沙箱运维](../../docs/platform.zh-CN.md)。同机双 Worker 测试不能验证物理主机故障。在线垃圾回收测试使用真实 PostgreSQL 和 MinIO，将测试时钟快进 25 小时。生产 CLI 始终使用系统时钟。SMTP 回环测试无法证明公网邮件投递成功。
