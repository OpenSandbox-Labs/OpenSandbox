# Worker 镜像分发

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](lazy.md)

选择 [EROFS](https://docs.kernel.org/filesystems/erofs.html) 可以沿用现有只读目录、dm-verity 校验和 runsc 启动流程。OCI 仍是模板交换格式。本次没有引入 [Nydus](https://github.com/dragonflyoss/nydus) 的额外服务或 [eStargz](https://github.com/containerd/stargz-snapshotter) 的快照插件，未做三者性能排名。

普通远端 Worker 沿用对象存储和 umoci。需要在完整镜像下载前启动时，可另外配置共享盘。两条路径都由调度器指定 OCI 清单摘要。

## 跨版本复用 OCI 层

![技术架构](./diagrams/layers.zh-CN.svg)

发布端先按 SHA-256 查询已有对象，只上传缺失的层和配置，最后发布清单。Worker 在首次使用或预热指定版本时读取清单，按摘要检查本机 `.cache/oci-blobs/sha256`。命中后重新计算摘要，在该版本的 OCI 目录建立硬链接。未命中或本地校验失败时，下载到临时文件并校验，再原子替换缓存。缓存与 OCI 目录需要支持硬链接并位于同一文件系统。

将大依赖放在稳定的基础层，更新小文件时只追加覆盖该文件的新层。这样第二版只传新层、配置和清单。重打整个单层会改变其摘要，整层需要重新传输。已存在的旧版布局不会自动导入共享缓存。缓存目前随节点保留，需监控空间和 inode。普通 OCI 路径需要在解包前取齐该版本引用的层。

在 Linux root 环境安装 Node.js、Rust 工具链、tar 和 umoci 后，从仓库根目录运行：

```sh
node tests/incremental-image.mjs
```

测试生成 8 MiB 随机文件和一个版本文件，第二版只覆盖版本文件。真实发布和拉取代码访问本地 HTTP 存储替身，按请求统计 PUT 和 GET 正文字节，不计 HEAD、协议头和 TLS。断言第二版两个方向各只传三个新对象、各小于 64 KiB，两次解包内容正确，两个布局中的基础层 inode 一致。此测试不验证云端鉴权或吞吐。

## 按块读取 SquashFS

发布机需要 jq、umoci、squashfs-tools 和 cryptsetup-bin。共享盘应只允许发布机写入，Worker 使用只读挂载。发布机从本地可信 OCI 缓存生成 SquashFS 和 dm-verity 哈希树：

```sh
id=$(cat .cache/image)
bash deploy/lazy-image.sh .cache "$id" /mnt/shared
```

通过可信配置渠道将发布机的 `.cache/lazy-pins/$id` 单独分发到 Worker 同一路径。该文件绑定 OCI 摘要与校验树根摘要，禁止从不可信共享盘直接读取。Worker 需保留对象存储配置，另设 `OPENSANDBOX_LAZY_DIR=/mnt/shared`，并具备 root 挂载权限、loop、dm-verity、SquashFS、mount 和 veritysetup。共享盘须支持 loop 文件后端。

已解包的本地缓存优先。冷节点按根摘要找到共享盘中的镜像，建立只读校验设备并挂载到 `.cache/images/$id`。内核读取访问到的数据和元数据块并校验。构建新标签仍使用完整 OCI 布局。缺少配置、校验设备创建失败或挂载失败时回退普通 OCI。挂载成功后，底层读失败或校验失败直接向调用方报错，不能在运行中悄悄切换文件系统。共享盘中断可能阻塞 I/O，应结合挂载超时和节点摘除策略运维。

每个 SquashFS 版本在发布端独立制作，不保证发布到共享盘的流量随文件变更量缩小。发布后保留仍有节点引用的版本。先排空使用镜像的实例、停止相关 Worker，再执行 `umount ".cache/images/$id"`。延迟删除会在最后一个引用释放后回收校验设备。

在具备上述内核能力的 Linux root 环境运行 `bash tests/lazy-image.sh`。脚本刻意破坏随机冷文件中间的块，检查挂载和热文件读取成功、冷文件读取失败。该用例使用本地目录模拟共享盘，不能证明跨机网络传输量。

## EROFS 与首命令验证

需要直接读取未压缩数据块时，在发布机安装 erofs-utils，确认 Worker 内核支持 EROFS，沿用上面的共享盘和 dm-verity 配置。未压缩镜像可能占用更多共享空间。

```sh
id=$(cat .cache/image)
bash deploy/lazy-image.sh .cache "$id" /mnt/shared erofs
```

发布端生成 `root.erofs` 和 `root.verity`。按前述可信渠道下发 `erofs:<根摘要>` 格式的 pin，Worker 只按本地 pin 选择文件系统。省略第四个参数或指定 `squashfs` 继续发布旧版裸摘要。旧 Worker 请沿用裸摘要。已挂载的版本不会因 pin 改变而热切换，需按上述排空和卸载流程切换。EROFS 无法挂载时回退完整 OCI，挂载后的坏块直接报错。

完整验证需同时具备两种文件系统和制作工具、Rust 工具链、GNU coreutils、ldd、findmnt 以及 `.cache/runsc`（也可指定 `RUNSC` 或使用 PATH 中的 runsc）。以 Linux root 执行 `LAZY_ROUNDS=10 bash tests/lazy-image.sh`。默认每种格式跑 3 轮，逐轮新建校验设备，保留宿主页缓存。计时从启动挂载测试进程到 gVisor 中的 `/bin/cat /hot` 退出，包含挂载与运行时启停，排除编译、发布、调度和 API。脚本核对输出、Worker 无 OCI 布局、dm 设备读取字节小于镜像大小，并检查损坏的冷文件读取失败。读取量按 dm 设备统计，不含校验树流量。p50 和 p99 采用最近秩，小样本仅用于回归。

## Worker 缓存与预读

同一个 OCI 层默认按摘要复用。在共享盘上为每个源 Worker 提供独立的只读挂载，禁止租户写入。下列选项相互独立。

| Worker 配置 | 作用 |
| --- | --- |
| `OPENSANDBOX_BLOB_PEERS=/mnt/a/oci-blobs:/mnt/b/oci-blobs` | 各目录对应源节点的 `.cache/oci-blobs`。本地未命中时，先从已验证清单取得配置和层的长度与摘要，再尝试从其他节点拷贝。清单仍从对象存储读取。 |
| `OPENSANDBOX_OCI_PEER_EXPORT=1` | 源节点在空间允许时额外保留新分发的应用归档，权限为 0600。需要为归档预留磁盘。 |
| `OPENSANDBOX_OCI_PEERS=/mnt/a/oci:/mnt/b/oci` | 目录对应源节点的运行目录 `worker/<node>/oci`。仅在工作区授权通过且数据库已绑定归档摘要时启用。 |
| `OPENSANDBOX_IMAGE_PREFETCH=0` | 关闭默认启用的热点预读。 |

缓存路径用冒号分隔，必须是管理员指定的绝对路径。对端缺失、链接异常、校验失败或等待超过 3 秒时回源。此方式需要运维挂载目录，不自动发现其他主机。挂载的读权限应仅授予可信 Worker。

Linux 5.6 及以上，Worker 在镜像冷启动期间用 inotify 记录常见引导目录中的文件打开事件。每个摘要最多记录 64 个文件，内存最多保留 64 个摘要，进程重启后重新学习。同一版本并发访问可能合并。后续冷启动在后台通过 fadvise 建议内核预读，单文件最多 1 MiB，每轮最多 8 MiB，最多 4 个并行任务。跳过软链接、特殊文件和嵌套挂载。内核可忽略建议。

## 在独立 Linux 测试机上验证

完成[部署](quickstart.zh-CN.md)并准备源码测试依赖。以下脚本创建临时测试数据，需 root。对象存储测试使用独立的 MinIO 容器。最后一条还需要 rclone、FUSE 和 EROFS 工具。

```bash
node tests/incremental-image.mjs
bash tests/image-prefetch.sh
LAZY_SDK_TEST=s3 LAZY_ROUNDS=10 bash tests/registry-minio.sh
```

最后一项将镜像与校验树上传到 MinIO，每轮重新挂载只读对象存储，用官方 E2B SDK 创建实例并校验命令输出。报告分别记录客户端耗时、块设备读取量和对象服务响应正文字节。挂载对象存储、制作镜像和预热准备均在计时外。可以设置 `LAZY_SDK_TEST=1` 改用本地目录验证挂载。详见[性能测试](benchmarks.zh-CN.md)。
