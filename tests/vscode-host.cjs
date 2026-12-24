// 在隔离的 VS Code Extension Host 中运行，避免用模拟接口替代实际激活。
const assert = require('node:assert/strict')
const vscode = require('vscode')

exports.run = async () => {
  const extension = vscode.extensions.getExtension('opensandbox-labs.opensandbox-remote')
  assert.ok(extension, '未发现本地开发扩展')
  assert.equal(extension.extensionPath, process.env.OPENSANDBOX_EXTENSION_PATH)
  await extension.activate()
  assert.equal(extension.isActive, true)
  console.log('PASS VS Code Extension Host 激活 OpenSandbox Remote', vscode.version, extension.packageJSON.version)
  const names = await vscode.commands.getCommands(true)
  for (const name of ['opensandbox.connect', 'opensandbox.terminal', 'opensandbox.disconnect']) {
    assert.ok(names.includes(name), name)
    console.log('PASS VS Code 命令注册', name)
  }
}
