# Proactive memory reclamation on local workers

[Home](../README.md) · [Documentation](README.md) · [简体中文](memory-reclaim.zh-CN.md)

Workers reclaim idle file caches only when pool policy is `auto` and the heartbeat and pressure sample are fresh. The worker acquires the instance lock and skips active commands, live streams, protected jobs, light sleep and the hold after a scale-up. CPU usage must be at most 5% with no significant CPU or memory PSI pressure inside the instance.

| Host stage | Eligible instances | Idle time | Cold pages retained | Request | Cooldown |
| --- | --- | --- | --- | --- | --- |
| `normal` | Autoscaled | ≥ 15 s | 16 MiB | 4–32 MiB | 30 s |
| `reclaim`, `stop`, `migrate`, `pause`, `emergency` | Including fixed sizes | ≥ 5 s | 8 MiB | 4–64 MiB | 10 s |

The worker reads cgroup v2 `memory.stat`. It takes the smaller of `inactive_file` and file cache excluding shared memory, mapped files, dirty pages and writeback. It subtracts the retained allowance before writing to `memory.reclaim`. A cooldown marker in the instance directory survives worker restarts.

Sandboxes on the same worker can reuse read-only template pages across starts and forks. New built-in images retain up to 64 directory entries per read-only application mount (`/app` and `/deps`). Older images and writable mounts keep their original behavior. The worker uses one representative address space per sandbox in host `smaps`, counting only read-only file mappings under selected template paths without anonymous pages. Estimated savings (`sharedBytes`) equal RSS minus PSS for those mappings. Other mappers affect PSS, so this does not predict how much memory stopping a sandbox will release. The estimate of per-instance private memory (`privateBytes`) uses cgroup `anon + shmem`. Neither estimate changes billing or admission. Measure [image file reuse](implementation/distribution.md) separately. Cached pack bytes on disk do not measure resident pages.

The worker prefers `swappiness=0` and tries the legacy interface only with `memory.swap.max=0` if the parameter is unsupported. Scaling continues without reclaim support. The kernel selects pages and may partially satisfy a request. Logs show the request size. Pressure events record the change in cgroup `memory.current` before and after collection. Concurrent allocations can make the net savings negative.

Reclamation leaves the hard limit intact. Scale-down requires three consecutive samples at or below 30% memory usage, a fresh measurement with the guest suspended and at least 32 MiB of runtime headroom. Violating this floor prevents scale-down. Bursts above the hard limit can still cause OOM.

Run as root from a disk-backed checkout on a Linux test host with the cgroup v2 memory controller.

```sh
bash tests/memory-reclaim.sh
bash tests/accept.sh share-v19
```

The first script creates a temporary 256 MiB child cgroup and writes and syncs a 96 MiB file. It exercises the actual reclaim function and checks for at least a 50% net reduction relative to initially reclaimable bytes, cooldown, unchanged hard limit, process survival, file integrity and zero oom and oom_kill events. Exit 77 means missing host capabilities. Use `tests/local-elastic.mjs` for end-to-end scaling and application heartbeats.

The second test runs two instances and ten forks on one isolated worker. It checks device and inode identity, PSS and a 90% savings target for a model file and a dependency separately, then verifies copy-on-write behavior, heap isolation and pause/resume.
