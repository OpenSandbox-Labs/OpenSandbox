# Call a protected API

Use e2b and a base image with curl. Allow HTTPS to httpbingo.org. Its echo endpoint returns the injected header to the guest. Only a random, powerless test value is sent. Never use a real secret here.

Run from the repository root in Bash with Node.js 22+ and npm.

```bash
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
export E2B_API_KEY
npm ci --prefix examples
node examples/credentials/index.mjs
unset E2B_API_KEY
```

Expected output

```text
PASS proxy injected the test header without an environment variable
```

The script deletes its sandbox in finally.
