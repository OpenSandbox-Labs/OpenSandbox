// 阿里云代码解释器指南的 SDK 路径。图表用工作盘 SVG，避免依赖预装 Matplotlib。
import { Sandbox } from '@e2b/code-interpreter'
import { client, assert } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE ?? '', /^opensandbox_test_[a-f0-9]+$/)
const owner = await client()
let box
async function run(code, options) {
  const result = await box.runCode(code, options)
  assert.equal(result.error, undefined, JSON.stringify(result.error))
  return result
}
try {
  box = await Sandbox.create('code-interpreter-v1', { ...owner.opts, timeoutMs: 180_000 })
  const cwd = '/home/user/plots'
  await box.files.makeDir(cwd)
  const context = await box.createCodeContext({ language: 'python', cwd })
  const currentDir = async () => (await box.listCodeContexts()).find(c => c.id === context.id)?.cwd
  assert.equal(await currentDir(), cwd)
  await assert.rejects(box.createCodeContext({ language: 'python', cwd: '/etc' }))
  const first = await run(`
import os, sys
values = [1, 4, 9]
print('hello')
print('warning', file=sys.stderr)
class Summary:
    def _repr_json_(self): return {'values': values}
    def _repr_html_(self): return ('<b>14</b>', {})
display(Summary())
sum(values)
`, { context })
  assert.equal(first.logs.stdout.join('').trim(), 'hello')
  assert.equal(first.logs.stderr.join('').trim(), 'warning')
  assert.equal(first.text, '14')
  assert.deepEqual(first.results[0].json, { values: [1, 4, 9] })
  assert.equal(first.results[0].html, '<b>14</b>')
  const chart = await run(`
points = ' '.join(f'{x},{10-y}' for x,y in enumerate(values))
with open('chart.svg', 'w') as f:
    f.write(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 3 10"><polyline points="{points}" stroke="blue" fill="none"/></svg>')
os.chdir('..')
`, { context })
  assert.equal(chart.executionCount, first.executionCount + 1)
  assert.equal(await currentDir(), '/home/user')
  const bytes = await box.files.read(cwd + '/chart.svg', { format: 'bytes' })
  assert.match(Buffer.from(bytes).toString(), /<polyline points="0,9 1,6 2,1"/)
  assert.equal((await box.runCode('values')).error.name, 'NameError')
  await box.restartCodeContext(context)
  assert.equal(await currentDir(), cwd)
  assert.equal((await box.runCode('values', { context })).error.name, 'NameError')
  await box.removeCodeContext(context)
  assert.equal(await currentDir(), undefined)
  console.log('PASS 上下文目录、隔离、重启、输出、异常、图表下载')

  assert.equal((await run('Promise.resolve(42)', { language: 'js' })).text, '42')
  assert.match((await box.runCode('Promise.reject(new Error("bad input"))', { language: 'javascript' })).error.value, /bad input/)
  await box.files.write('math.mjs', 'export const factor = 6')
  const ts = await run(`
    import { factor } from './math.mjs'
    const value: number = await Promise.resolve(7 * factor)
    console.log(value)
  `, { language: 'ts' })
  assert.equal(ts.logs.stdout.join('').trim(), '42')
  assert.equal((await run('echo hello', { language: 'bash' })).logs.stdout.join('').trim(), 'hello')
  console.log('PASS JavaScript Promise、TypeScript 顶层 await 和本地模块、Bash')
} finally {
  if (box) await owner.remove(box.sandboxId)
  await owner.logout()
}
process.exit(0)
