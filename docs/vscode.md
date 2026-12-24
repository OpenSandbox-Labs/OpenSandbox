# Remote development in VS Code

[Home](../README.md) · [Documentation](README.md) · [简体中文](vscode.zh-CN.md)

Use desktop VS Code 1.101 or later and Node.js 22.19 or later for both packaging and the extension host. Start a sandbox and obtain its ID, tenant API key and API endpoint. Use an SSH tunnel to loopback or HTTPS for other addresses.

## Install

Run from the repository root. If the code command is unavailable, choose **Install from VSIX** in the Extensions panel overflow menu and select the generated file.

```bash
cd editors/vscode
npm ci --ignore-scripts
npx --yes @vscode/vsce@3.6.2 package --allow-missing-repository --out /tmp/opensandbox-remote.vsix
code --install-extension /tmp/opensandbox-remote.vsix
```

## Verify

1. Run **OpenSandbox: Connect to Sandbox** from the Command Palette and enter the API endpoint, sandbox ID and API key. A new window opens `/home/user`.
2. Create `hello.txt` in Explorer, save a line of text and rename the file to `message.txt`.
3. Run **OpenSandbox: Open Terminal** and enter `cat /home/user/message.txt`. Verify the text, then run `echo remote > /home/user/result.txt`. Open the result in Explorer, refreshing manually if necessary.
4. Run **OpenSandbox: Disconnect** to remove credentials and close the folder. Closing the window alone preserves the connection for recent folders. Disconnecting leaves the sandbox running and billing active.

VS Code SecretStorage holds connection details. The extension uses E2B files and interactive PTY without installing VS Code Server. Only terminals opened with the command above run remotely. Language servers, debuggers and other extensions requiring disk paths may lack virtual workspace support. Refresh manually after file watcher disconnects. Separate overwrite checks and writes cannot prevent concurrent overwrites.

## Automated checks

From the repository root run `node tests/vscode-local.mjs` for address and path restrictions. Install test dependencies and start the local test service before `node tests/vscode.mjs`. The test uses tests/runtime.mjs service identity checks and tenant settings, creates a temporary base sandbox, checks binary transfers, overwrite restrictions, renaming, PTY reads and deletion, then destroys the sandbox. Editor events are simulated. Verify desktop windows and SecretStorage manually as above.
