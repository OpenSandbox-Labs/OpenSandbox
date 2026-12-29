# Quickstart

[Home](../README.md) · [Documentation](README.md) · [简体中文](quickstart.zh-CN.md)

**Docker Compose is the recommended deployment.** Compose runs the API, both consoles, PostgreSQL, Redis, MinIO and monitoring. A gVisor worker runs on the same Linux host and executes sandbox workloads.

Use a dedicated Ubuntu 24.04 x86-64 server with systemd, cgroup v2 (cpu, memory, pids), sudo, curl and internet access. Reserve 4 cores, 8 GiB RAM and 40 GiB free disk.

## Start the control plane with Docker Compose

Run once on the server. The installer adds missing Docker and Compose dependencies, verifies the worker archive against its SHA-256 file and pulls the matching API image.

```bash
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v2.0.0/deploy/install-release.sh | sudo bash -s -- install v2.0.0
```

## Start the host worker

The installer starts the worker automatically and waits for readiness. Verify that the service is active and at least one worker is ready.

```bash
sudo systemctl is-active opensandbox-compose-worker.service
curl -fsS http://127.0.0.1:18790/readyz
curl -fsS http://127.0.0.1:18789/readyz
```

## Connect from a laptop

Skip the tunnel if your browser runs on the server. Otherwise, run this on your laptop, replacing `user@server` with your SSH destination. Keep the terminal open.

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18789:127.0.0.1:18789 user@server
```

On the server, generate a private administrator link.

```bash
sudo opensandbox-release admin
```

Open the full URL including the fragment. On a fresh installation enter the workspace owner’s email and workspace name. Save both credentials before continuing. They appear only once. The administrator token signs you into operations. Use the workspace API key for the SDK. Existing installations with business accounts skip setup.

Available templates include `python` (Python 3.12), `node` (Node.js 22), `java` (OpenJDK 21), `go` (Go 1.22), `browser` (Chromium). The website Playground runs JavaScript locally in your browser. Use the SDK below to test the installed server.

## Run the SDK example

Use the setup key or create a workspace key in **API Keys** with metadata, lifecycle, execution and file permissions. On your laptop, use curl, Bash and Node.js 22.19 or later in a fresh directory.

```bash
npm install --prefix . --ignore-scripts --save-exact @e2b/code-interpreter@2.9.1 e2b@2.68.0
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v2.0.0/tests/quickstart.mjs -o quickstart.mjs
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
E2B_API_KEY="$E2B_API_KEY" node quickstart.mjs
unset E2B_API_KEY
```

The [example](../tests/quickstart.mjs) writes three rows to a file, counts them with a shell command and stores a number in the interpreter. After pausing and reconnecting, it compares both results and prints `count=3`. It then releases the sandbox. The [compatibility matrix](../protocol-support.json) covers a separate baseline of `@e2b/code-interpreter@2.8.3` and `e2b@2.55.0`. This example uses newer clients and checks only the workflow above.

## Operate the host

[Signed image distribution](distribution.md) is off by default. To share identical read-only image files across templates, configure a publisher and verify the worker’s Linux capabilities after the SDK example succeeds. Continue using the same template ID.

Check the installed and latest versions, then inspect the worker logs.

```bash
sudo opensandbox-release check
sudo journalctl -u opensandbox-compose-worker.service -n 100 --no-pager
```

To add a trusted host, verify its identity and enable SSH forwarding. Replace the IP and user with a root or sudo account. Enter the password at the prompt. The optional final arguments are port and pool.

```bash
sudo opensandbox-release worker-add 192.0.2.10 ubuntu
```

After draining workloads and backing up data, use `sudo opensandbox-release upgrade` for the latest release or append a newer version tag. Use `sudo opensandbox-release rollback` only to switch back to the previous installed release. Data stays in place. See the [Compose guide](compose.md) for storage and source builds.
