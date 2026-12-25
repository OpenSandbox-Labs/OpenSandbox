# Check parallel file isolation

Reserve two concurrent base sandboxes in one workspace. Both write the same path before checking their own data and the absence of the other marker. This checks file isolation within a workspace only.

Use Node.js 22+, npm and e2b 2.55.0. From the repository root in Bash, set your running OpenSandbox endpoint and enter a workspace key when prompted.

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/multi-agent/index.mjs
unset E2B_API_KEY
```

Expected output

```text
alpha and beta: isolated files
```

The script kills its sandboxes in finally.
