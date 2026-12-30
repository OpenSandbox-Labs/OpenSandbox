# Worker 如何加载模板镜像

[文档目录](README.zh-CN.md) · [English](lazy.md) · [分发配置](distribution.zh-CN.md) · [文件共享原理](implementation/distribution.zh-CN.md)

主干的模板统一使用签名只读根，客户端仍用模板 ID。发布机接收 Dockerfile、Docker Hub 镜像或 OCI 布局，用 `umoci` 临时解包，生成 ComposeFS 元数据和 EROFS 内容包并签署清单。Worker 验签后挂载，读取时由 dm-verity 逐块校验。gVisor 仍通过 OCI Runtime Bundle 启动。

`OPENSANDBOX_DISTRIBUTION_MODE` 决定 Worker 何时取数据。两种模式都只在同一权限域内共享内容相同的文件。每个模板保留自己的路径和权限。工作盘、挂载卷和检查点独立管理。

**单机和多机都默认按需加载。** 例如启动 Python 时，Worker 可先读解释器和动态库，模型等用到时再读。已有完整包就直接挂载，无需重新下载。单机可直接从 MinIO 取缺块，多机可选用 [P2P](distribution.zh-CN.md#可选的节点互传) 分担回源流量。

| 模式 | 何时使用 | Worker 如何取数据 |
| --- | --- | --- |
| `lazy` | 单机和多机的默认值 | 通过 NBD 和 dm-clone 按需读取缺块，后台补齐本地副本。 |
| `local` | 显式指定，或通过无源站的离线包接入 | 挂载前备齐并校验完整包。缺包时可从已配置的源站下载。无需 NBD 和 dm-clone。 |

两种模式都要为完整包预留磁盘空间，切换前先做[宿主机与磁盘检查](distribution.zh-CN.md#宿主机与磁盘检查)。

## 如何判断实际走了哪条路径

![发布、加载和读取校验](diagrams/layers.zh-CN.svg)

在实际执行沙箱的 Worker 上加载[服务配置](distribution.zh-CN.md#发布与检查)。`IMAGE` 填运行镜像 `imageDigest` 去掉 `sha256:` 的值，`SCOPE` 填镜像上报中的工作区共享域，获批公共镜像填 `public`。

```bash
dir=${OPENSANDBOX_DISTRIBUTION_DIR:-${OPENSANDBOX_STATE:?}/distribution}
printf 'mode=%s\n' "${OPENSANDBOX_DISTRIBUTION_MODE:-lazy}"
bash deploy/distribution.sh check
findmnt -n -M "$dir/scoped/${SCOPE:?}/roots/${IMAGE:?}" -o TARGET,FSTYPE
```

两种模式都应显示 `overlay`。在 **镜像分发 → 模板镜像** 核对共享域、摘要和节点。`lazy` 模式下挂载就绪时仍可能有 `cachedBytes < bytes`。缺少清单、签名错误或挂载失败会中止准备，Worker 不会回退到解包 OCI。

<a id="按块读取-squashfs"></a>

## 迁移旧共享盘镜像

Worker 不再挂载共享盘上的单独 SquashFS 或 EROFS 镜像。请保留原始可信 OCI 来源及摘要。启动或恢复旧模板前，先在发布机上[迁移](distribution.zh-CN.md#升级已有资源池)。只有旧共享盘镜像和 pin 文件无法完成迁移。

## EROFS 与首命令验证

[导入一个测试模板](distribution.zh-CN.md#先用一个模板验证)，对校验已知文件内容的命令计时。只查长度可能仅需读取元数据。要验证离线读取，先等待缓存补齐，再[隔离镜像来源](distribution.zh-CN.md#演练源站离线)，新建沙箱重复验证。

## 启动文件预读

Linux 5.6 及以上，Worker 可用 inotify 观察常用引导目录中的文件打开事件。进程内按共享域和镜像摘要区分，最多保留 64 组记录，每组至多 64 个文件。同一版本并发启动时共用一次采样，Worker 重启后重新学习。

后续启动时最多 4 个后台任务通过 `fadvise` 建议内核预读，单文件最多 1 MiB，每次启动最多 8 MiB。跳过软链接、特殊文件和嵌套挂载。内核可忽略建议。设置 `OPENSANDBOX_IMAGE_PREFETCH=0` 可关闭预读，加载模式和预热池不受影响。

## 在独立 Linux 测试机上验证

按[分发测试指南](../tests/distribution/README.zh-CN.md)验证签名挂载、文件复用和下载中断。请使用独立测试桶和数据库。

[v2.0.0 共享盘测试](https://github.com/OpenSandbox-Labs/OpenSandbox/blob/v2.0.0/docs/lazy.zh-CN.md)使用本地目录或 MinIO 配合 rclone，核对首命令输出、设备读取量和坏块拦截。[历史结果](benchmarks.zh-CN.md)只适用于当时的实现。
