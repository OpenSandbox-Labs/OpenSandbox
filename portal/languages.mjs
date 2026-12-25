import start from './python/start.mjs'
import session from './python/session.mjs'
import tools from './python/tools.mjs'
import network from './python/network.mjs'

export const python = { ...start, ...session, ...tools, ...network }
function tabs(lang, source, other, target) {
  const fence = '```'
  return ['::: code-group', '', fence + lang + ' [JavaScript / TypeScript]', source.trimEnd(), fence,
    '', fence + other + ' [Python]', target.trimEnd(), fence, '', ':::'].join('\n')
}

// 按手册的固定章节 ID 配对。两种界面语言共用同一份 Python，管理 API 仍保留原文。
export function languages(id, body, zh, read) {
  if (!python[id]?.some(Boolean)) return body
  let index = 0
  body = body.replace(/^```(js|javascript|bash)\n([\s\S]*?)^```$/gm, (block, lang, source) => {
    if (lang === 'bash') {
      if (id === 'sdk' && source.includes('node quickstart.mjs'))
        return tabs(lang, source, lang, 'python quickstart.py')
      if (!['sdk','e2b','options'].includes(id) || !source.includes('npm install')) return block
      const dir = id === 'sdk' ? 'mkdir opensandbox-demo && cd opensandbox-demo\n' : ''
      return tabs(lang, source, lang, dir + 'python3 -m venv .venv\nsource .venv/bin/activate\npython -m pip install e2b==2.68.1 e2b-code-interpreter==2.11.16')
    }
    const code = python[id][index++]
    return code ? tabs(lang, source, 'python', code) : block
  })
  if (python[id].length > index) throw Error('Unpaired Python example: ' + id)
  if (id === 'options') {
    const title = zh ? '通过 HTTP 查询沙箱' : 'Look up a sandbox over HTTP'
    const note = zh ? '设置已有实例的 `SANDBOX_ID`。以下示例调用 E2B 兼容接口，不会唤醒实例。Java 示例使用 JDK 17 标准库，保存为 `CheckSandbox.java` 后执行 `java CheckSandbox.java`。' : 'Set `SANDBOX_ID` to an existing instance. This E2B-compatible request does not wake it. Save the Java example as `CheckSandbox.java` and run `java CheckSandbox.java` with JDK 17 or later.'
    const curl = 'curl -fsS -o /dev/null -w "%{http_code}\\n" -H "X-API-Key: $E2B_API_KEY" "$OPENSANDBOX_URL/sandboxes/$SANDBOX_ID"'
    return body.trimEnd() + '\n\n## ' + title + '\n\n' + note + '\n\n::: code-group\n\n```java [Java]\n' + read('portal/CheckSandbox.java') + '```\n\n```bash [cURL]\n' + curl + '\n```\n\n:::\n'
  }
  if (id === 'sdk') {
    const heading = zh ? '使用 OpenSandbox 原生客户端' : 'Use native OpenSandbox clients'
    const note = zh ? '以下示例使用仓库中的 Go 和 Rust 客户端。请在仓库根目录执行所选语言的命令，验证文件写入、命令执行和暂停恢复。' : 'These examples use the Go and Rust clients in this repository. Run the selected command from the repository root to verify file writes, commands, pause and resume.'
    const blocks = [['go','Go','native.go','(cd sdk/go && go run ../../tests/sdk/native.go)'],
      ['rust','Rust','live.rs','cargo test --manifest-path sdk/rust/Cargo.toml --test live -- --ignored']]
    const group = blocks.map(([lang,name,file,cmd]) => '```' + lang + ' [' + name + ']\n// ' + cmd + '\n' + read('tests/sdk/' + file).trimEnd() + '\n```')
    return body.trimEnd() + '\n\n## ' + heading + '\n\n' + note + '\n\n::: code-group\n\n' + group.join('\n\n') + '\n\n:::\n'
  }
  if (id !== 'e2b' && body.includes('from sandbox_config import opts')) {
    const note = zh ? '使用 Python 时，先[配置 sandbox_config.py](#e2b)，再将 Python 标签中的代码保存为同目录下的 `example.py`，运行 `python example.py`。Python 超时参数以秒为单位。' : 'For Python, [prepare sandbox_config.py](#e2b), save the Python tab as `example.py` alongside it, then run `python example.py`. Timeouts are in seconds.'
    body = body.replace('::: code-group',note+'\n\n::: code-group')
  }
  return body
}
