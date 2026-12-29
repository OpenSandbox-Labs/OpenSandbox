# Worker 如何加载模板镜像

[文档目录](README.zh-CN.md) · [English](lazy.md) · [配置签名分发](distribution.zh-CN.md) · [文件共享原理](implementation/distribution.zh-CN.md)

下面三种方式决定 Worker 从哪里取得模板的**只读根文件系统**。客户端仍使用模板 ID，Worker 根据构建版本确定运行镜像摘要。

| 部署方式 | 冷节点如何启动 | 需要准备什么 |
| --- | --- | --- |
| 标准 OCI（默认） | 缺少指定镜像时先下载，再用 `umoci` 解包完整的 OCI 布局。 | 本地 OCI 布局或已配置的对象存储。按每个镜像及其解包结果预留空间。 |
| v2 签名分发（按需启用） | 验证清单、元数据和哈希树，挂载后按需读取缺失块。 | 可信发布机、验签公钥和兼容的 Linux 设备。配置和磁盘预留见[运维手册](distribution.zh-CN.md)。 |
| 只读共享盘（可选） | 挂载共享盘上的整份 SquashFS 或 EROFS 镜像，内核按访问校验数据块。 | 只读共享盘、每个镜像的可信 pin 文件及下文的宿主机工具。每个版本单独制作。 |

跨模板复用内容相同的文件，请启用 v2 签名分发。在同一共享域内，ComposeFS 把各模板中的路径关联到不可变 EROFS 包里的文件内容。下文的共享盘也可使用 EROFS，每个版本生成独立镜像。两种方式都不存储沙箱工作盘、挂载卷、快照或检查点。

**从旧版升级时**，先更新读取镜像的 Worker，再更新发布机。新发布的兼容镜像按清单摘要独立保存在 `oci/images/<digest>/`。仅当该版本还没有新格式清单时，Worker 才读取旧的 `oci/blobs/sha256/`。新清单指向的对象缺失或损坏会导致加载失败。保留旧版本的源对象，直到依赖它们的模板和快照均已迁移或过期。不同版本的完整 OCI 副本可能增加传输量和磁盘占用，请与签名内容包分开计量。

## 如何判断实际走了哪条路径

![模板镜像加载路径](diagrams/layers.zh-CN.svg)

普通实例启动时，若已启用签名分发且宿主机支持，Worker 优先尝试签名镜像。未启用、宿主机能力预检未通过或没有匹配的签名清单时，可使用已有的本地根目录。本地没有缓存时，先尝试已配置的共享盘挂载，最后才解包 OCI。需要生成新 OCI 版本的构建仍须取得完整布局。

签名无效、共享域或摘要不符、读取签名清单报错都会导致准备失败。下文的独立共享盘镜像若挂载失败，可以回退到 OCI。挂载成功后的读取错误直接返回给调用方。对比启动时间前，先核对 Worker 日志和挂载类型。

在 Worker 上加载[服务环境](distribution.zh-CN.md)，进入服务工作目录。`IMAGE` 填去掉 `sha256:` 前缀的运行镜像摘要，`SCOPE` 填工作区共享域或 `public`。

```bash
root=".cache/images/${IMAGE:?}"
if [ -n "${OPENSANDBOX_DISTRIBUTION_DIR:-}" ]; then
  for scope in "${SCOPE:?}" public; do
    path="$OPENSANDBOX_DISTRIBUTION_DIR/scoped/$scope/roots/$IMAGE"
    findmnt -n -M "$path" -o TARGET,FSTYPE || true
    [ "$scope" != public ] || break
  done
fi
if ! findmnt -n -M "$root" -o TARGET,FSTYPE && [ -x "$root/bin/opensandbox-guest" ]; then
  printf 'OCI %s\n' "$root"
fi
```

`scoped` 下的 `overlay` 挂载表示有签名镜像根目录。`.cache/images/$IMAGE` 上的 SquashFS 或 EROFS 挂载来自独立共享盘。该目录有本地 Guest 可执行文件且没有挂载时，表示存在已解包的镜像。多份副本可以同时存在，请结合实际启动日志和共享域判断。

## 按块读取 SquashFS

在发布机工作目录以 root 操作，准备 jq、umoci、squashfs-tools 和 cryptsetup-bin。共享盘应只允许发布机写入，Worker 使用只读挂载。发布机从本地可信 OCI 缓存生成 SquashFS 和 dm-verity 哈希树。

```sh
id=$(cat .cache/image)
bash deploy/lazy-image.sh .cache "$id" /mnt/shared
```

通过可信配置渠道将发布机的 `.cache/lazy-pins/$id` 单独分发到 Worker 同一路径。该文件绑定 OCI 摘要与校验树根摘要，禁止从不可信共享盘直接读取。Worker 需保留对象存储配置，另设 `OPENSANDBOX_LAZY_DIR=/mnt/shared`，并具备 root 挂载权限、loop、dm-verity、SquashFS、mount 和 veritysetup。共享盘须支持 loop 文件后端。

冷节点按根摘要找到共享盘中的镜像，建立只读校验设备并挂载到 `.cache/images/$id`。内核校验访问到的数据和元数据块。共享盘中断可能阻塞 I/O，应结合挂载超时和节点摘除策略运维。

每个 SquashFS 版本在发布端独立制作，不保证发布到共享盘的流量随文件变更量缩小。发布后保留仍有节点引用的版本。先排空使用镜像的实例、停止相关 Worker，再执行 `umount ".cache/images/$id"`。延迟删除会在最后一个引用释放后回收校验设备。

## EROFS 与首命令验证

需要直接读取未压缩数据块时，在发布机安装 erofs-utils，确认 Worker 内核支持 EROFS，沿用上面的共享盘和 dm-verity 配置。未压缩镜像可能占用更多共享空间。

```sh
id=$(cat .cache/image)
bash deploy/lazy-image.sh .cache "$id" /mnt/shared erofs
```

发布端生成 `root.erofs` 和 `root.verity`。按前述可信渠道下发 `erofs:<根摘要>` 格式的 pin，Worker 只按本地 pin 选择文件系统。省略第四个参数或指定 `squashfs` 继续发布旧版裸摘要。旧 Worker 请沿用裸摘要。已挂载的版本不会因 pin 改变而热切换，需按上述排空和卸载流程切换。EROFS 无法挂载时回退完整 OCI，挂载后的坏块直接报错。

完整验证需同时具备两种文件系统和制作工具、Rust 工具链、GNU coreutils、ldd、findmnt 以及 `.cache/runsc`（也可指定 `RUNSC` 或使用 PATH 中的 runsc）。下文的第一项测试用本地目录模拟共享盘，故意损坏冷文件中的一个数据块。默认每种格式跑 3 轮，逐轮新建校验设备，保留宿主页缓存。计时从启动挂载测试进程到 gVisor 中的 `/bin/cat /hot` 退出，包含挂载与运行时启停，排除编译、发布、调度和 API。脚本核对输出、Worker 无 OCI 布局、dm 设备读取字节小于镜像大小，并检查损坏的冷文件读取失败。读取量按 dm 设备统计，不含校验树流量，不能用于推算跨机传输量。p50 和 p99 采用最近秩，小样本仅用于回归。

## 启动文件预读

Linux 5.6 及以上，Worker 可在启动时用 inotify 观察常用引导目录中的文件打开事件。进程内最多保留 64 组记录，每组最多 64 个文件。普通镜像按摘要区分，签名镜像还区分共享域。同一版本并发启动时可能合并采样，Worker 重启后重新学习。

后续启动时最多 4 个后台任务通过 `fadvise` 建议内核预读，单文件最多 1 MiB，每次启动最多 8 MiB。跳过软链接、特殊文件和嵌套挂载。内核可忽略建议。设置 `OPENSANDBOX_IMAGE_PREFETCH=0` 可关闭预读。镜像分发和预热池配置保持不变。

## 在独立 Linux 测试机上验证

完成[部署](quickstart.zh-CN.md)并准备源码测试依赖。以下脚本创建临时测试数据，需 root。对象存储测试使用独立的 MinIO 容器。最后一条还需要 rclone、FUSE 和 EROFS 工具。

```bash
LAZY_ROUNDS=10 bash tests/lazy-image.sh
bash tests/image-prefetch.sh
LAZY_SDK_TEST=s3 LAZY_ROUNDS=10 bash tests/registry-minio.sh
```

最后一项将镜像与校验树上传到 MinIO，每轮重新挂载只读对象存储，用官方 E2B SDK 创建实例并校验命令输出。报告分别记录客户端耗时、块设备读取量和对象服务响应正文字节。挂载对象存储、制作镜像和预热准备均在计时外。可以设置 `LAZY_SDK_TEST=1` 改用本地目录验证挂载。详见[性能测试](benchmarks.zh-CN.md)。
