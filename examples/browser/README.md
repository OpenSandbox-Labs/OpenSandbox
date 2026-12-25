# Capture a Chromium page

Use the browser template with bundled Playwright, Chromium and the port 8000 web server. Visit a sandbox-local page, click its button and download the screenshot.

Use Node.js 22+, npm and e2b 2.55.0. From the repository root in Bash, set your running OpenSandbox endpoint and enter a workspace key when prompted.

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/browser/index.mjs
unset E2B_API_KEY
```

Expected output

```text
report.png: 720×480
```

The script kills its sandboxes in finally. Existing files are preserved. Remove the generated file with `rm report.png` before rerunning.
