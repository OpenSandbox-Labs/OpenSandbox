# Keep a workspace or share files

[Documentation](README.md) · [简体中文](volumes.zh-CN.md)

**Main branch, unreleased.** For a coding task that spans several sandboxes, keep the project at `/home/user`. For a dataset that several agents read, mount a named volume at `/mnt/data`. The [console guide](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/volumes.html) walks through both choices.

## Choose what survives release

Send one of these bodies to `POST /sandboxes`. Replace the volume ID with one from your workspace. The examples are independent.

| Goal | Request body | Release behavior |
| --- | --- | --- |
| Disposable files | `{"templateID":"base"}` | Deletes the automatically created private local volume |
| Keep the project | `{"templateID":"base","keepWorkspace":true}` | Retains an exclusive named volume, `workspace-<sid>` |
| Reopen a project | `{"templateID":"base","volumeMounts":[{"name":"VOLUME_ID","path":"/home/user"}]}` | Leaves the existing volume intact |
| Keep only results | `{"templateID":"base","volumeMounts":[{"name":"VOLUME_ID","path":"/mnt/data"}]}` | Retains the data volume and deletes the default private volume |

For `/home/user`, select one whole writable volume at creation. Its own capacity applies. Omit `diskSizeMB`. Supply up to five distinct mounts in total, including data volumes and live mounts. Templates and live mounts cannot set this path. Omit `subPath`, `readOnly` and `keepWorkspace` in that mount scenario. You cannot replace it while running. Use `/tmp` for disposable scratch space. Files go directly to mounted volumes. Closing a sandbox requires no copy-back step.

- Resuming the same sandbox after a full pause remounts the original volumes, including any at `/home/user`. Later writes survive. A recovery point requires matching mount settings.
- Fork and named snapshots give each new sandbox a private copy of `/home/user` and drop its original volume mount. Mounts under `/mnt` still reference live volumes.

## Keep a workspace with the native SDK

Use the SDK source from the same branch as the server. Each example assumes an authenticated `client`. To reopen a saved volume, replace `keepWorkspace` with the `volumeMounts` option above.

| SDK | Create a sandbox and keep its workspace on release |
| --- | --- |
| Python | `box = client.create("base", keepWorkspace=True)` |
| TypeScript | `const box = await client.create("base", 300, { keepWorkspace: true })` |
| Go | `box, err := client.CreateWithOptions("base", 300, map[string]any{"keepWorkspace": true})` |
| Rust | `let reply = client.create_with_options("base", std::time::Duration::from_secs(300), None, serde_json::json!({"keepWorkspace": true})).await?;` |

## Choose placement and access

Use `POST /console/volumes` with a console session. Supply a unique `name`. Optional `poolID` limits placement to an authorized pool. If omitted, use the returned `pool` on subsequent requests. The default `sizeMB` is 128 MiB (16–8192 MiB). Use `GET /console/volumes` to find a volume by ID and confirm `status: "ready"` and `mountBlocked: false`.

- **type** controls location. `local` (default) uses XFS project quotas on one worker. `shared` uses JuiceFS and mounts directly on eligible workers in the same pool. A shared volume’s management node handles operations such as resize and deletion. Other workspaces cannot use its ID.
- **shareable** controls concurrency for either type. The default is `true`. Set `false` to allow one active sandbox at a time. A second reader also needs a free slot. Coordinate concurrent updates in the application.
- **readOnly** defaults to `false`. A volume-level restriction applies to every mount. A writable volume can be mounted read-only by a consumer. To seed data, write it through a writable mount first.

## Write a file and reopen it

Use the [session helper](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/setup.html) and a full workspace API key for the same workspace. Save the example next to `opensandbox.mjs` and run it with Node.js 22. It creates a shared volume and two successive sandboxes, then leaves the volume for inspection. Use `type: 'local'` to try the same workflow on one worker.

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

Expect `ready` on the second run. Verify actual worker IDs in operations before concluding that the file crossed hosts. After inspection, remove the test volume under **Volumes**. Deletion removes its files. For an existing instance, use [live mounts](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/mount.html) under `/mnt/live/<name>`.

## Prepare workers

Follow the [source Compose steps](compose.md). Compose initializes a separate PostgreSQL database for JuiceFS metadata and a dedicated MinIO bucket for file data. The host worker needs both XFS with project quotas and the JuiceFS client. Check that `init-juicefs-db` and `init-juicefs` exited successfully with `docker compose ps -a`. The `juicefs` database stores metadata and `opensandbox-juicefs` stores objects. Check each worker in the pool. Do not change the MinIO port of a formatted filesystem or initialize an empty replacement when metadata is unavailable.

From the repository root, run `sudo bash install.sh compose-worker` after the control plane is ready. It installs the host tools. The worker calls `deploy/volumes.sh mount` on startup. In another root shell, use the same state directory and overrides as the worker.

| Setting | Default and requirements |
| --- | --- |
| `OPENSANDBOX_XFS_ROOT` | `$OPENSANDBOX_STATE/xfs`. For an external directory, pre-mount XFS with reflink and enforced project quotas. |
| `OPENSANDBOX_XFS_SIZE_GIB` | 64 GiB for a new sparse `xfs.img`. Each sandbox has a separate capacity limit. Changing it does not grow an existing image. Monitor free space both inside XFS and on its host filesystem. |
| `OPENSANDBOX_JUICEFS_ROOT` | `$OPENSANDBOX_STATE/juicefs`. Pre-mount custom paths with the same JuiceFS filesystem on all eligible workers. |

```bash
export OPENSANDBOX_STATE="${OPENSANDBOX_STATE:-$PWD/.state/compose-worker}"
export OPENSANDBOX_JUICEFS_ROOT="${OPENSANDBOX_JUICEFS_ROOT:-$OPENSANDBOX_STATE/juicefs}"
bash deploy/volumes.sh check
findmnt -T "${OPENSANDBOX_XFS_ROOT:-${OPENSANDBOX_STATE:?}/xfs}" -o TARGET,FSTYPE,OPTIONS
findmnt -T "${OPENSANDBOX_JUICEFS_ROOT:-${OPENSANDBOX_STATE:?}/juicefs}" -o TARGET,FSTYPE
```

Use the worker’s environment. Check that the first mount is XFS with `prjquota` or `pquota` and the second is JuiceFS. A directory on the underlying root filesystem is insufficient. Back up local XFS data and both parts of JuiceFS independently of sandbox checkpoints.

For workers enrolled by SSH, automatic JuiceFS setup uses the Compose loopback origin. The metadata database is forwarded to port 35432. File objects use the original MinIO port (19000 by default), separately from the artifact tunnel on 39000. Check that these ports are available on the remote worker.

## Troubleshoot

- **409 volume_in_use**. Release the exclusive volume from the other active sandbox. For mounts selected at creation, pause fully or release that sandbox after saving work.
- **No capacity for shared volumes**. Check worker health and the JuiceFS mount in the selected pool. Verify metadata connectivity, bucket address and the SSH tunnels on remote workers.
- **Mount denied**. Check workspace, pool, access policy and active users. For a local volume verify the owning worker. Light sleep retains mounts. Verify that an existing subdirectory is relative and contains no symbolic links.
- **Writes fail**. Check read-only flags, project quota, available blocks and inodes. Inspect the actual mount before retrying. A shared filesystem does not by itself make the control plane highly available.
