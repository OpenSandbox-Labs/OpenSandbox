# 保留工作盘或跨节点共享文件

[技术文档](README.zh-CN.md) · [English](volumes.md)

**主干未发布**。编程任务要换沙箱继续做，可保留 `/home/user` 里的项目。多个 Agent 共用数据集，可将命名卷挂到 `/mnt/data`。具体操作见[控制台手册](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/volumes.html)。

## 选择释放后保留的内容

以下请求体任选其一发送到 `POST /sandboxes`。卷 ID 替换为当前工作区的实际值。

| 目标 | 请求体 | 释放后 |
| --- | --- | --- |
| 临时文件 | `{"templateID":"base"}` | 删除自动创建的本地私有卷 |
| 保留项目 | `{"templateID":"base","keepWorkspace":true}` | 保留为独占命名卷 `workspace-<sid>` |
| 重新打开项目 | `{"templateID":"base","volumeMounts":[{"name":"VOLUME_ID","path":"/home/user"}]}` | 保留已有卷 |
| 仅保留结果 | `{"templateID":"base","volumeMounts":[{"name":"VOLUME_ID","path":"/mnt/data"}]}` | 保留数据卷，删除默认私有卷 |

创建实例时，`/home/user` 只能挂载一个完整的可写卷。容量以该卷为准，省略 `diskSizeMB`。还可同时挂载数据卷，含在线追加合计最多 5 个，卷和路径均不能重复。模板和在线挂载不能指定此路径。这种用法省略 `subPath`、`readOnly` 和 `keepWorkspace`，运行中不能替换。临时数据放在 `/tmp`。文件直接写入挂载卷，释放时无需另行回写。

- 完整暂停后恢复原实例时，所有挂载都沿用原卷，包括挂在 `/home/user` 的卷。暂停后的写入不会被覆盖。旧恢复点的挂载配置必须与当前配置一致。
- Fork 和命名快照为每个新实例复制独立的 `/home/user` 工作盘，移除该路径的原卷挂载。`/mnt` 下的挂载仍按引用读取原卷当前数据。

## 用原生 SDK 保留项目

请使用与服务端同分支的 SDK 源码。以下示例假设已创建并认证 `client`。要重新打开已有卷，将 `keepWorkspace` 换成上表的 `volumeMounts` 参数。

| SDK | 创建沙箱并在释放时保留工作目录 |
| --- | --- |
| Python | `box = client.create("base", keepWorkspace=True)` |
| TypeScript | `const box = await client.create("base", 300, { keepWorkspace: true })` |
| Go | `box, err := client.CreateWithOptions("base", 300, map[string]any{"keepWorkspace": true})` |
| Rust | `let reply = client.create_with_options("base", std::time::Duration::from_secs(300), None, serde_json::json!({"keepWorkspace": true})).await?;` |

## 选择挂载范围和权限

用控制台会话调用 `POST /console/volumes`。填写不重复的 `name`。可选的 `poolID` 指定有权限的资源池，省略时后续请求使用返回的 `pool`。`sizeMB` 默认 128 MiB（16–8192 MiB）。通过 `GET /console/volumes` 按 ID 查找卷，确认 `status: "ready"` 且 `mountBlocked: false`。

- **type** 决定挂载位置。`local`（默认）使用单台 Worker 上的 XFS 项目配额。`shared` 使用 JuiceFS，同池符合条件的 Worker 可直接挂载。共享卷的管理节点负责调整容量、删除等操作。其他工作区不能凭 ID 挂载该卷。
- **shareable** 决定两类卷的并发挂载规则，默认 `true`。设为 `false` 时同时只允许一个活跃实例挂载，第二个只读实例也需要等待。并发写入由应用协调。
- **readOnly** 默认 `false`。卷级只读对全部挂载生效。可写卷也可为某个使用者设置只读挂载。要准备数据，先通过可写挂载写入文件。

## 写入文件，再换实例读回

准备[会话辅助脚本](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/setup.html)和同一工作区的完整权限 API Key。将下例保存到 `opensandbox.mjs` 同目录，用 Node.js 22 执行。脚本创建共享卷，先后运行两个沙箱，保留卷供检查。改为 `type: 'local'` 即可在单节点验证。

```javascript
import { login, logout, opensandbox, Sandbox, opts } from './opensandbox.mjs'
await login()
try {
  const volume = await opensandbox('/console/volumes', {
    method: 'POST',
    body: { name: 'reports-' + Date.now(), type: 'shared',
            sizeMB: 128, shareable: true, readOnly: false }
  })
  console.log(volume.id, volume.pool)
  if (volume.status !== 'ready') throw Error('Check volume status')
  for (const readOnly of [false, true]) {
    const { sandboxID } = await opensandbox('/sandboxes', {
      method: 'POST',
      body: { templateID: 'base', poolID: volume.pool,
              volumeMounts: [{ name: volume.id, path: '/mnt/data', readOnly }] }
    })
    try {
      const box = await Sandbox.connect(sandboxID, opts)
      const cmd = readOnly ? 'cat /mnt/data/check.txt' : 'echo ready > /mnt/data/check.txt'
      const result = await box.commands.run(cmd)
      if (readOnly && result.stdout.trim() !== 'ready') throw Error('Unexpected contents')
      console.log(sandboxID, result.stdout.trim())
    } finally {
      await opensandbox('/sandboxes/' + sandboxID, { method: 'DELETE' })
    }
  }
} finally {
  await logout()
}
```

第二次应输出 `ready`。只有在运维侧确认两次执行的 Worker ID 不同，才能据此判断跨节点读取成功。检查完后在 **存储卷** 中删除测试卷，卷内文件会一并删除。已有实例可[在线挂载](https://opensandbox-labs.github.io/OpenSandbox/docs/zh/manual/mount.html)到 `/mnt/live/<名称>`。

## 准备 Worker

按 [Compose 源码部署](compose.zh-CN.md)启动。Compose 初始化独立 PostgreSQL 数据库存放 JuiceFS 元数据，在专用 MinIO 桶存放文件内容。宿主机 Worker 需要启用项目配额的 XFS 和 JuiceFS 客户端。用 `docker compose ps -a` 确认 `init-juicefs-db` 和 `init-juicefs` 正常退出。元数据存放在 `juicefs` 数据库，对象存放在 `opensandbox-juicefs` 桶。逐台检查池内节点。已格式化的文件系统不要更改 MinIO 端口，元数据不可用时不要用新建空文件系统替代。

管控服务就绪后在仓库根目录执行 `sudo bash install.sh compose-worker` 安装宿主机依赖，Worker 启动时调用 `deploy/volumes.sh mount`。另开 root 终端，在同一目录使用与 Worker 一致的状态目录和自定义配置。

| 配置 | 默认值与要求 |
| --- | --- |
| `OPENSANDBOX_XFS_ROOT` | `$OPENSANDBOX_STATE/xfs`。外部目录须预先挂载 XFS，开启 reflink 并强制执行项目配额。 |
| `OPENSANDBOX_XFS_SIZE_GIB` | 首次创建稀疏镜像 `xfs.img` 时默认 64 GiB。该参数设置宿主机镜像大小，单个沙箱另有容量限制。修改后不会扩展已有镜像。监控 XFS 和承载镜像的文件系统两处剩余空间。 |
| `OPENSANDBOX_JUICEFS_ROOT` | `$OPENSANDBOX_STATE/juicefs`。自定义路径须在所有合格节点预先挂载同一 JuiceFS 文件系统。 |

```bash
export OPENSANDBOX_STATE="${OPENSANDBOX_STATE:-$PWD/.state/compose-worker}"
export OPENSANDBOX_JUICEFS_ROOT="${OPENSANDBOX_JUICEFS_ROOT:-$OPENSANDBOX_STATE/juicefs}"
bash deploy/volumes.sh check
findmnt -T "${OPENSANDBOX_XFS_ROOT:-${OPENSANDBOX_STATE:?}/xfs}" -o TARGET,FSTYPE,OPTIONS
findmnt -T "${OPENSANDBOX_JUICEFS_ROOT:-${OPENSANDBOX_STATE:?}/juicefs}" -o TARGET,FSTYPE
```

使用 Worker 的环境变量。第一处应为带 `prjquota` 或 `pquota` 的 XFS，第二处应为 JuiceFS。仅有宿主机根文件系统下的同名目录不足以工作。独立于沙箱检查点备份本地 XFS 数据、JuiceFS 元数据和对象数据。

通过 SSH 纳管节点时，自动挂载 JuiceFS 依赖 Compose 回环源站。元数据库转发到远端 35432 端口，文件对象沿用 MinIO 原端口（默认 19000），与 39000 制品转发端口分开。确保远端 Worker 这些端口可用。

## 排查问题

- **409 volume_in_use**。先解除另一个活跃实例对独占卷的占用。创建时指定的挂载无法在线卸载，可保存任务后完整暂停或释放占用实例。
- **没有共享卷容量**。检查所选池的 Worker 健康状态和 JuiceFS 挂载。核对元数据库连接、桶地址和远端节点的 SSH 隧道。
- **拒绝挂载**。核对工作区、资源池、挂载权限和活跃挂载。本地卷还需核对所属 Worker。浅休眠仍占用挂载。数据卷子目录须是已有相对路径，不能含符号链接。
- **写入失败**。检查只读标志、项目配额、剩余块和 inode，重试前确认实际挂载。共享文件系统本身不能保证管控层高可用。
