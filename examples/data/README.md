# Analyze CSV sales in Python

The code-interpreter-v1 template needs Python with its standard library. Upload a CSV, calculate totals and export the result to the local working directory.

Use Node.js 22+, npm and @e2b/code-interpreter 2.8.3. From the repository root in Bash, set your running OpenSandbox endpoint and enter a workspace key when prompted.

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/data/index.mjs
unset E2B_API_KEY
```

Expected output

```text
summary.json: total=60 mean=20
```

The script kills its sandboxes in finally. Existing files are preserved. Remove the generated file with `rm summary.json` before rerunning.
