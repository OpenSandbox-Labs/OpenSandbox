# Quickstart

[Home](../README.md) · [Documentation](README.md) · [简体中文](quickstart.zh-CN.md)

| Your setup | Start here |
| --- | --- |
| Existing service | [Run the SDK example](#run-the-sdk-example) with your gateway URL and workspace API key. |
| First installation | Use the **Docker Compose release** below (recommended). No checkout needed. |
| Developing the server | [Build from source](compose.md#build-from-source) on a separate host. |

## Start the control plane with Docker Compose

The command below installs the published v2.0.0 release. To try automatic [signed image distribution](distribution.md), [build the main branch from source](compose.md).

Run on a dedicated **Ubuntu 24.04 x86-64 server** with 4 cores, 8 GiB RAM, 40 GiB free disk, sudo, curl, internet access, systemd and cgroup v2 (cpu, memory, pids).

```bash
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v2.0.0/deploy/install-release.sh | sudo bash -s -- install v2.0.0
```

The installer adds Docker and Compose if needed. The gateway and consoles share `http://127.0.0.1:18789`.

## Start the host worker

The gVisor worker starts automatically. **`OpenSandbox v2.0.0 ready`** confirms the first install created and deleted a Python sandbox.

<details>
<summary>No ready message? Check the worker and API on the server</summary>

First check that the installer verified the worker archive’s SHA-256 and pulled the matching API image.

```bash
sudo systemctl is-active opensandbox-compose-worker.service
curl -fsS http://127.0.0.1:18790/readyz
curl -fsS http://127.0.0.1:18789/readyz
```

Expect `active`, a worker `status` of `ready` and an API `workers` count of at least 1. Otherwise [check the logs](#operate-the-host).

</details>

## Connect from a laptop

On your **laptop**, replace `user@server` and keep the SSH tunnel open. Skip this if both browser and SDK run on the server.

```bash
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:18789:127.0.0.1:18789 user@server
```

On the **server**, generate a single-use administrator link.

```bash
sudo opensandbox-release admin
```

Open the full link including `#login=…` on your **laptop** within 60 seconds. Keep it private. Generate another if it expires.

Enter the owner’s email and workspace name. Select **Create workspace and credentials**. Existing accounts skip setup. **Save both credentials now. They appear only once.**

- Use the workspace API key (`e2b_`) with the SDK.
- Use the administrator token (`ops_`) to sign in to Operations.

## Run the SDK example

On your **laptop**, use Bash, curl, npm and Node.js 22.19+ in an empty directory. Replace `OPENSANDBOX_URL` below with your team’s gateway URL, such as `https://sandbox.example.com`, without a path or trailing slash. Keep the default for SSH.

<details>
<summary>Need a workspace API key?</summary>

Ask the owner to select **API Keys → Create API key → Selected workspace permissions** and allow metadata, lifecycle, execution and file access. A key limited to an existing sandbox cannot create one.

</details>

```bash
npm install --prefix . --ignore-scripts --save-exact @e2b/code-interpreter@2.9.1 e2b@2.68.0
curl -fsSL https://raw.githubusercontent.com/OpenSandbox-Labs/OpenSandbox/v2.0.0/tests/quickstart.mjs -o quickstart.mjs
export OPENSANDBOX_URL=http://127.0.0.1:18789
read -rsp 'Workspace API key: ' E2B_API_KEY && echo
E2B_API_KEY="$E2B_API_KEY" node quickstart.mjs
unset E2B_API_KEY
```

Expect **`count=3`** and a clean exit. The [example](../tests/quickstart.mjs) counts file lines, pauses, reconnects, compares the saved count with a JavaScript variable and releases the sandbox. The website Playground runs only in your browser.

## Operate the host

Before changing ports, external storage or worker settings, check [which file to edit and how to apply changes](configuration/host.md#where-to-make-changes).

- Connection failed? Check the SSH tunnel and gateway URL. For 401 or 403, check the workspace key, expiry and permissions.
- Service unavailable? [Check the API and worker](troubleshooting/README.md), then inspect the version and logs on the server.

```bash
sudo opensandbox-release check
sudo journalctl -u opensandbox-compose-worker.service -n 100 --no-pager
```

<details>
<summary>Add a worker over SSH</summary>

Verify the new host’s identity and allow SSH forwarding. On the original server, substitute the IP and a root or sudo user. Enter the password when prompted. Optionally append port and pool.

```bash
sudo opensandbox-release worker-add 192.0.2.10 ubuntu
```

</details>

Before switching versions, drain workloads and [back up data](compose.md#data-and-tuning) first. Use `sudo opensandbox-release upgrade` for the latest release or append a newer tag. `sudo opensandbox-release rollback` only switches to the previous installed version. Data stays in place.

[Built-in templates](https://opensandbox-labs.github.io/OpenSandbox/docs/manual/market.html) · [Migrate existing images](distribution.md#upgrade-an-existing-pool) · [SDK compatibility by version](../protocol-support.json)
