const editor = document.querySelector('#source')
const output = document.querySelector('#result')
const run = document.querySelector('#run')
const sdk = document.querySelector('#sdk')
const copySdk = document.querySelector('#copy-sdk')
const frame = document.querySelector('#runner')

// 只传递编辑器内容，密钥与部署地址由用户在自己的终端配置。
function example() {
  copySdk.textContent = 'Copy SDK example'
  sdk.textContent = `import { Sandbox } from '@e2b/code-interpreter'

const url = process.env.OPENSANDBOX_URL
if (!url || !process.env.E2B_API_KEY) throw Error('Set URL and API key')
const box = await Sandbox.create('code-interpreter-v1', {
  apiKey: process.env.E2B_API_KEY, apiUrl: url, sandboxUrl: url
})
try {
  const result = await box.runCode(${JSON.stringify(editor.value)}, {
    language: 'javascript'
  })
  if (result.error) throw Error(result.error.value)
  console.log(result.logs.stdout.join(''))
} finally {
  await box.kill()
}`
}
editor.oninput = example
example()
copySdk.onclick = async () => {
  try {
    await navigator.clipboard.writeText(sdk.textContent)
    copySdk.textContent = 'Copied'
  } catch {
    getSelection().selectAllChildren(sdk)
    copySdk.textContent = 'Selected'
  }
}
frame.onload = () => { run.disabled = false }
frame.src = 'runner.html'
run.onclick = () => {
  run.disabled = true
  output.textContent = 'Running…'
  frame.contentWindow.postMessage(editor.value, '*')
}
window.addEventListener('message', event => {
  if (event.source !== frame.contentWindow || typeof event.data !== 'string') return
  output.textContent = event.data
  run.disabled = false
})
document.querySelector('#reset').onclick = () => {
  frame.contentWindow.postMessage(null, '*')
  editor.value = editor.defaultValue
  example()
}
