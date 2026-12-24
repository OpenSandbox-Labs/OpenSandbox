# 单沙箱实时诊断

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](diagnostics.md)

配置 `OPENSANDBOX_URL`、`E2B_API_KEY`，并将 `SID` 设为目标沙箱 ID，在仓库根目录执行以下命令。受限密钥需有目标沙箱的读取和执行权限，进程列表沿用命令查询的授权要求。

```sh
cargo build --locked --manifest-path client/Cargo.toml --target-dir client/target --bin opensandboxctl
client/target/debug/opensandboxctl diagnostics "$SID"
client/target/debug/opensandboxctl diagnostics "$SID" --count 10 --interval 2
```

默认采样一次。连续模式每行输出一份 JSON，每次完成后等待指定秒数。请求失败时退出，标准错误保留请求编号。诊断不会调用连接、续期或执行接口。

| data 字段 | 如何判断 |
| --- | --- |
| state、sleepMode | 暂停或浅休眠时进程和资源均为 null，不唤醒沙箱 |
| processes | 运行时托管的进程，按 PID 查看运行状态、退出码、PTY 和输出字节数。省略参数、环境变量和日志正文 |
| resources | 最近 15 秒内最新的 CPU 使用百分比、核数、内存和工作盘用量及容量。容量单位为字节，按 timestamp 判断新鲜度，无样本时为 null |
| network | GET /sandboxes/{sid}/network 返回的模式、限速、累计上传下载字节、累计排队毫秒及最近 20 条出站事件 |

各接口顺序读取，采样期间实例可能发生变化。代理模式下按提交给代理的载荷统计，取消后不回滚，闲置七天清除，不能据此结算。上下行速率单位为字节每秒，0 或 null 表示不限速。隔离和透明模式没有代理计数，显示 null。

在已初始化的一次性验收环境里，构建后运行 `node tests/diagnostics.mjs`。代理流量和限速另用 `node tests/network-meter.mjs` 验证。
