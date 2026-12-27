# Proactive memory reclamation on local workers

[Home](../README.md) · [Documentation](README.md) · [简体中文](memory-reclaim.zh-CN.md)

Only autoscaled local gVisor instances participate. Workers prioritize CPU and memory pressure stall information (PSI) and can raise a constrained resource directly to its reservation ceiling. After any increase, a 12-second hold prevents reclamation and scale-down while allowing further increases.

Every fifth cycle the worker checks three samples from the last 15 seconds under identical resource settings. With CPU at or below 30%, memory below 70%, no PSI pressure and the hold expired, it tries the instance's cgroup v2 `memory.reclaim`. The cold-page budget is the smaller of inactive_file and file cache excluding shared memory, mapped files, dirty pages and writeback. The worker reserves 16 MiB and requests 4–32 MiB per attempt. A 30-second cooldown marker in the instance directory survives worker restarts.

At the host memory PSI some.avg10 threshold (5% by default), workers may act on fewer low-load samples, reserve 8 MiB and request 4–64 MiB with a 10-second cooldown. Instance pressure and the hold still prevent reclamation. Within a shard, explicit cache hits rank first, then nodes running the same workspace, template revision and image to reuse read-only pages. Concurrent starts share one in-flight prefetch per digest. Anonymous heaps remain private.

The worker prefers `swappiness=0` and tries the legacy interface only with `memory.swap.max=0` if the parameter is unsupported. Scaling continues without reclaim support. The kernel selects pages and may partially satisfy a request. Logs show requested bytes and the net drop in memory.current, which includes concurrent allocation and release.

Reclamation leaves the hard limit intact. Scale-down requires three consecutive samples at or below 30% memory usage, a fresh measurement with the guest suspended and at least 32 MiB of runtime headroom. Violating this floor prevents scale-down. Bursts above the hard limit can still cause OOM.

Run as root from a disk-backed checkout on a Linux test host with the cgroup v2 memory controller.

```sh
bash tests/memory-reclaim.sh
```

The script creates a temporary 256 MiB child cgroup and writes and syncs a 96 MiB file. It exercises the actual reclaim function and checks memory reduction, cooldown, unchanged hard limit, process survival, file integrity and zero oom and oom_kill events. Exit 77 means missing host capabilities. Use `tests/local-elastic.mjs` for end-to-end scaling and application heartbeats.
