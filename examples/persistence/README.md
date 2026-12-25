# Hand off a batch report

Use @e2b/code-interpreter and a local owner key with console ticket access to create a temporary managed volume. Alternatively export OPENSANDBOX_VOLUME with a writable volume name. The producer exits before the reader starts.

Run from the repository root in Bash with Node.js 22+ and npm.

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/persistence/index.mjs
unset E2B_API_KEY
```

Expected output

```text
PASS new sandbox read 42 items from the volume
```

The script kills both sandboxes and deletes its temporary volume. It keeps supplied volumes and removes the report on success. An interrupted run may leave a UUID-named JSON file.
