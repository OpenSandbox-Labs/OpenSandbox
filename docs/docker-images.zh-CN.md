# 用 Docker 镜像创建沙箱模板

[文档中心](README.zh-CN.md) · [English](docker-images.md)

从镜像仓库或本地 `docker save` 归档导入 Linux 镜像，创建**工作区私有模板**。沙箱使用 gVisor，以 UID 1000 运行，根文件系统只读。镜像需要能在没有特权、Docker 套接字和宿主机设备的条件下启动。请为运行环境预留 `/.opensandbox` 路径，并提供 `/bin` 目录或指向 `usr/bin`、`/usr/bin` 的链接。

管理员从源文件制作镜像，见[从 Dockerfile 构建](templates.zh-CN.md)。使用默认策略试用公开仓库镜像，可直接跳到[创建模板](#创建模板)。

## 配置导入策略

管理员可在管理控制台设置全局导入策略，或选择工作区覆盖部分字段。下方列出默认配置。

```json
{
  "enabled": true,
  "registries": ["docker.io", "ghcr.io"],
  "uploadGiB": 10,
  "expandedGiB": 30,
  "concurrency": 2,
  "daily": 10,
  "minFreeGiB": 5
}
```

管理接口使用 `/admin/api/import-policy`。省略查询参数操作全局策略，添加 `?team=<工作区 ID>` 操作指定工作区。用 `GET` 查看生效值，用 `PUT` 替换该范围的全部配置。例如，工作区提交 `{"daily":20}` 后，其他字段都跟随全局设置。用 `DELETE` 清除该范围的配置，工作区恢复继承，全局恢复默认值。

在[用 Compose 部署](quickstart.zh-CN.md)的主机上确认 Worker 已安装 `skopeo`、`umoci`、`patchelf`、`bubblewrap` 和 `curl`。设置 `OPENSANDBOX_IMAGE_IMPORT=0` 可强制该 Worker 退出导入，即使策略允许也不会执行。`OPENSANDBOX_REGISTRIES` 提供策略未指定仓库时的默认列表，多项用英文逗号分隔。修改环境变量后重启对应服务。

使用 Harbor 或阿里云 ACR 时，将实际仓库主机名加入 `registries`，可以包含端口，不要带协议和仓库路径。确认 Worker 信任仓库证书，能访问认证服务和镜像层下载地址。等下一次心跳后，用完整权限的工作区密钥请求 `GET /template-imports`，检查 `enabled`、`registries` 和 `policy`。若无法导入，请检查工作区的节点池权限、Worker 健康状态和可用磁盘。注入前，Worker 要求缓存所在文件系统的可用空间至少为实测展开大小的两倍，加上 `minFreeGiB`。若启用[签名分发](distribution.zh-CN.md)，还要为内容包等额外预留空间。

导入默认执行镜像静态检查。若要求漏洞扫描及验签，按[构建与校验](template-builds.zh-CN.md)部署 Syft、Grype、cosign 和签名密钥，并在 Worker 上设置 `OPENSANDBOX_ATTEST=1`。不要导入含凭证的镜像，旧镜像层中也不能残留密钥。

自签名仓库请把公开 CA 证书放在 Worker 的 `/etc/containers/certs.d/<主机名及端口>/ca.crt`。镜像支持未压缩或 gzip 压缩的 OCI 层，各层解压后的 tar 数据合计不能超过 `expandedGiB` 指定的上限（默认 30 GiB）。手动重试和检查更新也会占用每天的导入次数。

## 创建模板

以工作区所有者身份进入**沙箱模板 → Docker 镜像 → 导入镜像**，选择**镜像仓库**，填写模板名 `my-python` 和镜像地址 `python:3.12-slim`。私有镜像请先在**仓库凭证 → 添加凭证**中配置只有拉取权限的身份，再选择对应主机的凭证。点击**创建模板**，等待状态变为 `ready`。

自动化场景下，下面两种方式任选一种。设置 `OPENSANDBOX_URL` 为 API 地址，通过密钥管理工具提供 `E2B_API_KEY`。每次新建模板使用不同的名称。

```bash
opensandboxctl import-image my-python python:3.12-slim --options '{"memoryMB":512}' --wait
```

```python
from opensandbox import Client

client = Client()
job = client.import_image("my-python", "python:3.12-slim", memoryMB=512)
ready = client.wait_import(job["id"])
with client.create(ready["templateID"]) as box:
    result = box.run(["/usr/local/bin/python", "-V"])
    if result["exitCode"] != 0:
        raise RuntimeError(result["stderr"].decode())
    print(result["stdout"].decode().strip())
```

[Python SDK](../sdk/python/README.zh-CN.md) 示例会输出镜像中的 Python 版本，随后清理实例并保留模板。在导入详情中，用任务 `id` 追踪进度，用 `templateID` [创建实例](guides/e2b.zh-CN.md)，用 `imageDigest` 确认运行镜像。格式转换和注入 Guest 后，运行镜像摘要可能与仓库或归档的 `sourceDigest` 不同。

发布机和 Worker 启用 [v2 签名分发](distribution.zh-CN.md)后，平台可以复用本工作区其他模板中内容相同的只读文件。私有共享域由服务端确定。导入状态 `ready` 表示模板已发布，各节点可能仍需下载数据。未启用签名分发时，Worker 可加载[完整的 OCI 镜像](lazy.zh-CN.md)。

## 上传本地镜像

在导入对话框选择**本地归档**。用 `docker save` 导出单个与 Worker 架构相符的 Linux 镜像。本地归档不能指定远端凭证或启用自动更新。

```bash
docker save -o image.tar my-app:1.0
opensandboxctl import-image my-app --archive image.tar --wait
```

控制台根据 `GET /template-imports` 返回的 `multipart` 判断是否支持分片直传。使用 S3 兼容存储时，归档大小受 `policy.uploadGiB` 限制，默认 10 GiB，可调范围为 1 到 150 GiB。请在一小时内完成上传。每片 16 MiB，最大归档共 9,600 片。预签名地址默认使用存储服务端点。如果浏览器无法访问该地址，请将 `OPENSANDBOX_ARTIFACT_PUBLIC_ENDPOINT` 设为浏览器可访问的 HTTPS 地址。本机测试可用 localhost。MinIO 的 CORS 规则需允许控制台来源发起 `PUT` 并向浏览器暴露响应头 `ETag`。

1. 向 `POST /template-imports/uploads` 提交 `{"name":"my-app","size":104857600}`，将 `size` 替换为文件实际字节数。其他模板参数与 `name` 同级。返回值包含 `id`、`partSize` 和有序的 `urls` 数组。
2. 按 `partSize` 字节切片，最后一片可较短。将每片直接 `PUT` 到对应的预签名地址，不附带工作区密钥。按分片顺序保存响应头 `ETag`。
3. 向 `POST /template-imports/uploads/{id}/complete` 提交 `{"etags":["…","…"]}`，返回导入任务。若中途取消，调用 `DELETE /template-imports/uploads/{id}`。

未使用 S3 时，旧版上传接口上限为 256 MiB。向 `POST /template-imports/upload?name=my-app` 发送原始 tar 数据，并设置 `Content-Type: application/octet-stream`。查询参数中不要包含敏感信息。导入成功后释放上传的归档，失败时最多保留 24 小时用于重试。

## 通过 API 管理导入

使用 `X-API-Key` 鉴权，非回环地址请使用 HTTPS。以下 OpenSandbox 扩展接口需要不限制范围的工作区密钥。操作私有仓库凭证还需要 `allowSecrets`。控制台会话使用相同路径并加上 `/console` 前缀。重试、检查更新和停止自动检查需要使用提交任务时的密钥，或以工作区所有者身份操作。

| 请求 | 用途 |
| --- | --- |
| `GET /template-imports` | 查看可用仓库、有权查看的凭证元数据和最近 50 个任务。 |
| `POST /template-imports` | 提交包含 `name`、`image` 的 JSON，可选 `credentialID`。 |
| `GET /template-imports/{id}` | 查看 `status`、`stage`、`logs` 及出错时的 `error`。 |
| `GET /template-imports/{id}/memory` | 启动实例后查看模板内存使用情况。 |
| `POST /template-imports/{id}/retry` | 修复原因后重试失败任务。归档过期后需要重新上传。 |
| `POST /template-imports/{id}/check` | 检查已就绪的仓库镜像，摘要变化时重新构建。 |
| `POST /template-imports/{id}/stop` | 关闭后续自动检查，已开始的任务仍可能完成。 |
| `POST /template-imports/credentials` | 保存 `name`、`registry`、`username` 和 `password`。返回的凭证 ID 只用于同工作区、同仓库主机。 |
| `DELETE /template-imports/credentials/{id}` | 删除凭证。请先停用依赖该凭证的自动检查。 |

用 `cpuCount`、`memoryMB` 和 `diskSizeMB` 设置资源规格。从仓库导入时，可用 `initCommand` 做初始化，用 `startCommand` 在每次启动时执行命令，用 `readyCommand` 做就绪检查，退出码为零表示就绪。`prewarm` 可设置 0 至 2 个预热实例，`snapshot: true` 请求创建初始化快照。请为这些资源预留配额。预热池、初始化快照与只读镜像缓存相互独立，详见[会话状态保留机制](implementation/runtime.zh-CN.md)。

## 查看文件页共享情况

启动多个实例后，用相同的工作区权限请求任务的 `/memory` 接口。先对比成功采样数 `sampled` 与运行实例数 `instances`。最多采样 32 个运行中的实例，每个实例从 cgroup 前 64 个任务中取模板文件 RSS 最大的一份映射视图。`sharedRatio` 按 `(rssBytes - pssBytes) / rssBytes` 估计文件映射因共享而节省的比例，为空表示没有可测样本。该指标不包含匿名堆和工作盘文件。采样对象是此模板运行中的实例。若要了解另一个模板在磁盘上复用了多少镜像数据，请比较[签名清单](implementation/distribution.zh-CN.md)。

## 排查任务与更新模板

Worker 从 PostgreSQL 领取排队任务，解析并固定镜像摘要，转换为 OCI，检查后注入 Guest 并隔离试跑。对标签设置 `autoUpdate: true` 后每小时检查更新。要精确复现版本，请在镜像仓库路径后加上 `@sha256:` 和摘要，并关闭自动更新。

- **持续排队**。核对 Worker 和允许的仓库。核对工作区排队和执行中的任务总数上限 `concurrency`，以及 24 小时内的提交上限 `daily`。
- **拉取或扫描失败**。检查镜像路径、架构、仓库访问权限和扫描策略。不要将凭证写入镜像地址。
- **试跑失败**。核对镜像入口命令、工作目录和就绪检查是否支持 UID 1000。临时数据写入 `/tmp`，会话文件写入 `/home/user`。删除沙箱后仍需保留的数据应提前导出或写入持久卷。
- **初始化失败**。先核对配额、节点容量及当前模板版本，再重试。重新提交前先确认是否已经生成模板。

回滚前先停止自动更新，避免再次跟随标签，再查看模板历史版本。[文件映射与内存共享](benchmarks.zh-CN.md)中说明了哪些镜像数据可共享、哪些仍占用私有堆。
