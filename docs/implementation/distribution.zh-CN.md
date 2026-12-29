# 从一个文件看懂镜像分发

[启用与运维](../distribution.zh-CN.md) · [OCI 层复用](../lazy.zh-CN.md) · [English](distribution.md)

## 先区分文件、包和块

假设模板 A 有一个 1 GiB 的只读模型 `/models/base.bin`。模板 B 把它移到了 `/opt/base.bin`，换了文件属主，又改了几行 Python 代码。运行 B 的 Agent 先执行 `python --version`，稍后才打开模型。

这里有三个独立的问题。**构建时**，新版本需要再存一份模型吗？**启动时**，Worker 需要先下载完整模型吗？**运行时**，两个沙箱能共享哪些物理内存？下面跟随这个文件走一遍启用签名分发后的路径。普通 OCI 模式仍可独立使用。

| 单位 | 如何识别 | 在例子中有什么用 |
| --- | --- | --- |
| 模板版本 | 共享范围与运行镜像摘要 | A、B 各有一份清单和自己的目录树。导入时可能注入运行组件，请使用平台返回的 imageDigest。 |
| 非空普通文件 | 文件内容的 SHA-256 | 模型的内容没变，路径、UID 和权限可以各不相同。 |
| EROFS 包 | 整个包的 SHA-256 | 一个包可收纳多个文件。不同模板可引用同一个不可变包，Worker 按包合并下载任务。 |
| 数据块 | 包内偏移，4 KiB 校验粒度 | 首次读取一小段模型时只需获取相关窗口，网络传输可合并多个块。 |

### 发布 B 时增加了什么

1. [构建器](../../src/builds/image.rs)校验 OCI 镜像，用 umoci 解包。[文件扫描](../../src/distribution/build.rs)记录每个路径的类型、权限、属主及内容摘要。目录和符号链接有独立记录，扫描不会沿符号链接读取宿主机文件。
2. 发布机用 mkcomposefs 写出 B 的元数据镜像。它在新路径记录原来的模型摘要。发布机在同一范围内查找可验证的包及索引，将已命中的模型从待打包集合移除。新代码写入增量包。这个过程仍需遍历和散列文件，节省的是重复打包、存储和分发。
3. [发布逻辑](../../src/distribution/trust.rs)将元数据、包和校验树写入对象存储，最后发布 Ed25519 签名清单，绑定范围、镜像摘要、元数据摘要、各包的长度、内容摘要、校验树摘要和校验根。Worker 使用独立配置的公钥验证。

假如旧包里同时有模型和 A 的旧代码，B 仍会引用整个包。B 的目录树只指向新代码。完整补齐后磁盘上仍有旧代码的字节，不能据此把两个不同授权范围的模板放到同一个包。目标包大小为 2 GiB，超大文件可单独成包。一个版本最多引用 256 个包，超过时优先保留复用字节最多的包，合并零散内容。改动模型中的一个字节会产生新的文件摘要。

## 运行 B 时怎样读到模型

| 发生的事 | 宿主机上的实际工作 |
| --- | --- |
| 找到文件 | Worker 挂载 ComposeFS 的 EROFS 元数据镜像。OverlayFS 从这层取得文件名和属性，按摘要从纯数据下层寻找内容。 |
| 启动解释器 | 先读取解释器、动态库等启动所需的内容。读取目录项或查询模型长度不需要读完模型。元数据、校验树和预读仍会消耗带宽。 |
| 第一次读取模型 | 若主机页缓存未命中，EROFS 将文件偏移映射到包中的块。dm-verity 校验读取结果。下方的 dm-clone 根据位图从本地目标盘或只读 NBD 源读取。 |
| 写入工作区 | 只读根和包保持不变。沙箱拥有独立的工作盘、进程与可写状态。 |

[ComposeFS](https://github.com/containers/composefs)规定如何把路径属性和外部内容引用写成文件系统镜像。Linux [OverlayFS](https://docs.kernel.org/filesystems/overlayfs.html)执行这个映射。挂载参数中类似 `lowerdir=meta::pack0::pack1` 的双冒号表示后面的层只提供数据。用户列目录时不会看到包中按摘要命名的文件。

两个沙箱在同一 Worker 上读取同一底层只读文件时，有机会命中相同的宿主文件页。页可能被回收，进程的 RSS 也会重复统计共享映射。不能把磁盘去重率直接当作内存节省率。Python 解压后的对象、匿名堆和写入后的私有页各自占用内存。[物理页测试](../../tests/distribution/sharing.mjs)针对只读映射。

## 本地缺块时从哪里取

[传输服务](../../src/distribution/transport/fetch.rs)在宿主机处理范围请求。不同窗口可从不同来源并发获取，同一个窗口会按顺序尝试允许的来源。

1. 先尝试可用的本地数据。启用节点互传时，按偏移轮换有完整副本的授权 Worker。供数节点可以直接读取已校验的本地包。
2. 公共包还可以通过 Dragonfly 的本机代理使用其他节点或种子的分片。私有包跳过代理缓存。工作盘、凭据、检查点和进程内存都不参与这条链路。
3. 策略允许时，在集群并发和带宽预算内回源到 S3 兼容存储。所有来源都失败时，未缓存的读取会失败。恢复来源后由应用重试，平台不会替用户重新执行命令。

节点连接使用专用 WireGuard 网络。[直连请求](../../src/distribution/transport/proof.rs)还需证明节点身份和授权范围。知道摘要不能取得下载权限。[传输校验](../../src/distribution/transport/verify.rs)沿哈希树核对收到的块，内核 [dm-verity](https://docs.kernel.org/admin-guide/device-mapper/verity.html)在挂载读取路径再次校验。验签失败时先核对信任根和制品，禁止放宽校验。

## 什么时候能断开镜像源

[dm-clone](https://docs.kernel.org/admin-guide/device-mapper/dm-clone.html)允许读取未补齐的区域。一次前台读取可能只留下缓存页。**读成功不代表该段已持久化。** [设备管理代码](../../src/distribution/devices.rs)禁用内核自主回填，由 Worker 按资源预算复制对齐窗口并保存进度。若在回填前丢失所有来源，缓存页被回收后再次读取也可能失败。

完整复制后还需校验整包。校验完成前进度可能差 4096 字节。成功后 Worker 将底层映射在线切换到本地盘，保留上层校验和挂载，断开只读源，用硬链接发布本地包。Dragonfly 的临时分片可在独立回收前额外占用空间。

逐个节点检查管理接口 `nodes[].stats.images[]` 中目标摘要的 `cachedBytes == bytes`。再在隔离环境断开镜像源和对端，创建新实例，实际读取并校验文件内容。重启宿主机还需准备启动镜像。控制面和依赖对象存储的检查点操作仍需各自的服务。

## 实算一次版本增量

在同一 Worker 上保留同一范围的两个版本。按[运维手册](../distribution.zh-CN.md)加载服务环境，安装 jq，设置 `SCOPE` 为准确的共享范围，`A` 和 `B` 为两个运行镜像摘要，均不含 `sha256:` 前缀。在服务目录用 Bash 执行下列只读命令。它比较本机清单，无需下载模型。

```bash
set -o pipefail
./target/debug/opensandbox distribution status |
  jq -es --arg scope "${SCOPE:?}" --arg a "${A:?}" --arg b "${B:?}" '
    def version($v):
      [ .[] | arrays | .[] | select(.scope == $scope and .image == $v) ]
      | if length == 1 then .[0].packs else error("expected one local manifest per version") end;
    version($a) as $old | version($b) as $new |
    ($old | map(.id)) as $known |
    [ $new[] | select(.id as $id | $known | index($id) == null) ] as $delta |
    {sharedPacks: (($new | length) - ($delta | length)),
     newPacks: ($delta | length), newPackBytes: ($delta | map(.bytes) | add // 0)}
  '
```

如果 A 有包 P，B 引用 P 并增加一个 8 MiB 的包 Q，结果是 `sharedPacks=1`、`newPacks=1`、`newPackBytes=8388608`。新包字节数不含元数据、校验树和代理缓存。若其他模板已在本机缓存 Q，实际新增下载量还会更小。`distribution status` 列出本地清单，后台进度请查管理接口的节点上报。

[复现实测](../../tests/distribution/README.zh-CN.md) · [查看原始数据](../benchmarks/distribution-v2.0.0.json) · [管理缓存与限速](../distribution.zh-CN.md)
