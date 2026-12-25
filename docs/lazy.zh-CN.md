# Worker 镜像分发

[返回首页](../README.zh-CN.md) · [文档目录](README.zh-CN.md) · [English](lazy.md)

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
