# Choose a sleep policy

For a task with brief gaps and longer approval waits, send these fields in the [create request](../reference/rest.md).

```json
{"timeout":1800,"autoPause":true,"autoResume":true,"lightSleepAfterSeconds":60,"idleSeconds":300}
```

## Wake on request

Set `autoResume` to let an eligible request wake a fully paused sandbox. Use `Sandbox.getInfo` to inspect it without waking it. Use [connect](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/connect.html) to resume explicitly, including after a filesystem-only pause. Reconnect streams after restoring a checkpoint.

## Freeze in place

After 60 idle seconds the worker can freeze the process. Check for `state=running` and `sleepMode=light`. The worker still reserves capacity. No durable checkpoint protects against loss of the node. Set the light threshold to zero to skip this stage.

## Release compute

At 300 seconds since the last activity, a full pause can save memory and disk and release compute. Protected activity can delay suspension. Confirm `state=paused` and `pauseMode=full` before relying on memory recovery. Transparent networking does not support a full checkpoint. A filesystem-only pause keeps files and loses process memory.

[Verify a variable across turns](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/resume.html) and compare the [runtime modes](../implementation/runtime.md).
