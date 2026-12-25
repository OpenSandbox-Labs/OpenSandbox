# What is OpenSandbox?

OpenSandbox gives an agent a Linux environment to run commands, edit files and use tools. The agent sends a request to a gateway. A worker starts the workload under gVisor and returns output through the API. Try [running a job](../guides/e2b.md) to see a complete task from creation through deletion.

## Core concepts

- A **workspace** groups members, permissions, API keys and quotas. Use a key scoped to the task.
- A **template** supplies the starting environment. A **sandbox** is one instance with its own ID and writable work disk. Save the ID to continue a task.
- A **volume** outlives a sandbox. A **snapshot** records a point in time. Restoring a sandbox does not rewind an attached volume.
- A **worker** hosts the process. API replicas share placement information so another replica can route a request to the same worker.

## Why OpenSandbox?

A coding agent can run a test in a disposable sandbox and delete it after collecting the output. For an approval step, [pause and resume](../guides/serverless.md) instead of rebuilding the workspace. Use a full checkpoint when interpreter variables matter. Keep important output on a separate volume if it must survive deletion.

Check [E2B compatibility](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/compat.html) before migrating an existing client. For a self-hosted service, review [deployment boundaries](../deployment/README.md) and [failure recovery](../operations/README.md).
