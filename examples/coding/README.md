# Repair a failing test

The base template needs Git and Node.js. Clone a local fixture inside the sandbox, reproduce the failure, edit add.mjs and rerun the test.

Use Node.js 22+, npm and e2b 2.55.0. From the repository root in Bash, set your running OpenSandbox endpoint and enter a workspace key when prompted.

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/coding/index.mjs
unset E2B_API_KEY
```

Expected output

```text
add.mjs: failing test → passed
```

The script kills its sandboxes in finally.
