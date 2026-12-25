# Resume an idle invoice agent

Use @e2b/code-interpreter and a Worker with full checkpoints. The agent waits for an eight-second idle policy to pause the session, reconnects and verifies the draft file and JavaScript variable. Allow two minutes for checkpoint publication.

Run from the repository root in Bash with Node.js 22+ and npm.

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/serverless/index.mjs
unset E2B_API_KEY
```

Expected output

```text
idle -> paused (full)
PASS resumed invoice, total = 42
```

The script deletes its sandbox in finally.
