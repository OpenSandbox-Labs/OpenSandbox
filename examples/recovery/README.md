# Recover a checkpoint on another Worker

Run only in a disposable Linux acceptance checkout with the debug binary, prepared gVisor image, Worker packaging tools, OpenSSL and initialized test state. Inherit the dedicated Compose project (osci prefix), PostgreSQL, Redis and loopback S3 settings from that stack. Reserve ports 43161–43163. Two real Workers with separate disks run on one host. The test rejects a foreign recovery key, restores a file and JavaScript counter on node-b, then migrates back.

Run from the repository root in Bash with Node.js 22+ and npm.

```bash
npm ci --prefix tests
: "${COMPOSE_PROJECT_NAME:?}" "${OPENSANDBOX_ARTIFACT_ENDPOINT:?}"
node examples/recovery/index.mjs
```

Expected output

```text
PASS checkpoint restored on node-b and returned to node-a
```

The harness creates a fresh test namespace and stops its API and Workers on exit. It removes temporary files and test state. The existing Compose stack stays up.
