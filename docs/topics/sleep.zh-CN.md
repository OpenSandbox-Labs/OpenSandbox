# 选择休眠策略

任务既有短暂间隔，也可能长时间等待审批。可在[创建请求](../reference/rest.zh-CN.md)中传入以下字段。

```json
{"timeout":1800,"autoPause":true,"autoResume":true,"lightSleepAfterSeconds":60,"idleSeconds":300}
```

## 按请求唤醒

开启 `autoResume` 后，符合条件的请求可以唤醒完整暂停的沙箱。只查看状态时使用 `Sandbox.getInfo`，避免唤醒。只盘暂停后需[主动连接](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/connect.html)。从检查点恢复后重新建立流式连接。

## 原地冻结

空闲 60 秒后，执行节点可以冻结进程。此时应看到 `state=running` 和 `sleepMode=light`。资源仍被占用，节点故障时没有可供恢复的持久检查点。浅休眠阈值设为零即可跳过这个阶段。

## 释放计算资源

从最后一次活动算起，空闲 300 秒后可以通过完整暂停保存内存和工作盘并释放计算资源。受保护的活动可能推迟暂停。需要恢复内存时，先确认 `state=paused` 和 `pauseMode=full`。透明网络不支持完整检查点。只盘暂停会保留文件，进程内存会丢失。

可以[跨轮验证变量](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/resume.html)，也可以查看[运行时模式对照](../implementation/runtime.zh-CN.md)。
