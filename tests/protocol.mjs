// 核验 SDK 和 MCP 协议。默认不联网，--live 复用原有隔离验收，不改写 SDK 或业务代码。
import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import { channel } from 'node:diagnostics_channel'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const runtime = fileURLToPath(new URL('../', import.meta.url))
const read = file => readFileSync(join(runtime, file), 'utf8')
const matrix = JSON.parse(read('protocol-support.json'))
const sdkRows = matrix.operations.filter(row => row.evidence.sdk)
const expected = new Set(sdkRows.flatMap(row => row.routes))

function checkContract() {
  assert.equal(matrix.schemaVersion, 1)
  const lock = JSON.parse(read('tests/package-lock.json')).packages
  const pkg = JSON.parse(read('tests/package.json'))
  for (const [name, version] of Object.entries(matrix.packages)) {
    assert.equal(pkg.overrides[name] ?? pkg.dependencies[name], version, name)
    assert.equal(lock['node_modules/' + name].version, version, name)
  }

  const sources = Object.fromEntries(Object.entries(matrix.suites).map(([suite, path]) => [suite, read(path)]))
  const ids = new Set()
  for (const { id, surface, status, scope, evidence, methods } of matrix.operations) {
    assert.ok(id && surface && scope && methods.length && !ids.has(id), id)
    ids.add(id)
    assert.ok(Object.hasOwn(matrix.status, status), id)
    if (['verified', 'partial'].includes(status)) assert.ok(Object.keys(evidence).length, id)
    for (const [suite, checks] of Object.entries(evidence)) {
      assert.ok(checks.length && sources[suite], id)
      for (const title of checks) assert.ok(sources[suite].includes(title), id + ' 未找到 ' + title)
    }
  }
  // 默认套件不含 OPENSANDBOX_LONG 的额外长任务。新增或重命名用例时也必须同步支持范围。
  const checks = [...sources.sdk.matchAll(/^  await check\('([^']+)'/gm)].map(m => m[1])
  assert.equal(checks.length, 33)
  assert.deepEqual(new Set(sdkRows.flatMap(row => row.evidence.sdk)), new Set(checks))
  const tools = [...read('src/mcp/tools.rs').matchAll(/tool\(\s*"([a-z_]+)"/g)].map(m => m[1])
  assert.equal(tools.length, 24)
  assert.deepEqual(matrix.mcpTools, tools)
  console.log('PASS 协议矩阵 · %d 个场景 · %d 项 SDK 检查 · %d 个 MCP 工具', ids.size, checks.length, tools.length)
}

function runExamples(dir) {
  // 空目录独立安装，不读取工作区的 node_modules，也不向 npm 传入验收密钥。
  const { PATH, npm_config_cache, E2B_API_KEY, OPENSANDBOX_URL } = process.env
  const env = { PATH, HOME: dir, npm_config_cache }
  function execute(command, args, extra = {}) {
    const result = spawnSync(command, args, { cwd: dir, env: { ...env, ...extra }, encoding: 'utf8', timeout: 120000 })
    assert.ok(![result.stdout, result.stderr].some(s => s?.includes(E2B_API_KEY)), '示例输出含验收密钥')
    assert.equal(result.status, 0, command + ' ' + args[0] + ' 执行失败')
    return result.stdout
  }
  execute('npm', ['init', '-y'])
  const names = ['e2b', '@e2b/code-interpreter', '@modelcontextprotocol/sdk']
  execute('npm', ['install', '--ignore-scripts', '--prefer-offline', '--save-exact', '--no-audit', '--no-fund',
    ...names.map(name => name + '@' + matrix.packages[name])])
  execute('npm', ['ls', ...names])
  writeFileSync(join(dir, 'quickstart.mjs'), read('tests/quickstart.mjs'))
  writeFileSync(join(dir, 'run.mjs'), read('tests/mcp-example.mjs'))
  assert.equal(execute(process.execPath, ['quickstart.mjs'], { E2B_API_KEY, OPENSANDBOX_URL }).trim(), 'count=3')
  for (const OPENSANDBOX_BIN of [undefined, join(runtime, 'target/debug/opensandbox')]) {
    const output = execute(process.execPath, ['run.mjs'], { E2B_API_KEY, OPENSANDBOX_MCP_URL: OPENSANDBOX_URL + '/mcp', OPENSANDBOX_BIN })
    assert.match(output, /\n42\nconsole\.log\(6\*7\)\n/)
    assert.deepEqual([...output.matchAll(/'([a-z_]+)'/g)].map(m => m[1]).sort(), matrix.mcpTools.toSorted())
  }
  console.log('PASS 文档示例 · 空目录安装 · E2B 基础包与解释器 · MCP HTTP 和 stdio')
}

async function boundaries(opts) {
  const { Sandbox } = await import('@e2b/code-interpreter')
  const badRequest = e => e.statusCode === 400
  for (const extra of [
    { network: { allowOut: ["https://invalid"] } },
    { network: { allowPublicTraffic: true } },
    { lifecycle: { onTimeout: { action: 'pause', mode: 'filesystem' } } }
  ]) {
    await assert.rejects(Sandbox.create('base', { ...opts, ...extra }), badRequest)
  }
  const box = await Sandbox.create('code-interpreter-v1', {...opts,allowInternetAccess:false})
  try {
    assert.equal((await box.getInfo()).envdVersion, matrix.envdVersion)
    await assert.rejects(Sandbox.connect(box.sandboxId, { ...opts, onResume: 'reboot' }), badRequest)
    await box.updateNetwork({ allowInternetAccess: false })
    assert.equal((await box.getInfo()).state, 'running')
    // 同一 SDK 有些选项在本地按 envd 版本拒绝，不能把这个错误解读为服务不在线。
    const unsupported = e => e.name === 'TemplateError'
    await assert.rejects(box.files.write('note.txt', 'test', { metadata: { type: 'text' } }), unsupported)
    for (const opt of [{ includeEntry: true }, { allowNetworkMounts: true }]) {
      await assert.rejects(box.files.watchDir('/home/user', () => {}, opt), unsupported)
    }
    console.log('PASS SDK 拒绝未支持的网络策略、冷启动覆盖、自动只盘暂停及高版本 envd 选项')

    const job = await box.commands.run('cat > input.txt', { background: true, stdin: true, timeoutMs: 15000 })
    await job.sendStdin('from-parent')
    await job.closeStdin()
    assert.equal((await job.wait()).exitCode, 0)
    assert.equal((await box.runCode('let n = 7; n', { language: 'javascript' })).text, '7')
    const [child] = await box.fork({ count: 1, timeoutMs: 120000 })
    assert.ok(child && !(child instanceof Error), '分叉未创建实例')
    try {
      assert.notEqual(child.sandboxId, box.sandboxId)
      assert.equal(await child.files.read('input.txt'), 'from-parent')
      assert.equal((await child.runCode('++n', { language: 'javascript' })).text, '8')
      assert.equal((await box.runCode('n', { language: 'javascript' })).text, '7')
    } finally {
      await child.kill()
    }
    console.log('PASS SDK 关闭标准输入，完整分叉保留文件且父子内存独立')
  } finally {
    await box.kill()
  }
}

async function observe() {
  // 只有 tests/accept.sh 创建的测试命名空间才能执行文档中的写操作。
  assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_[a-f0-9]{12}$/)
  const { root, client } = await import('./runtime.mjs')
  const user = await client()
  await user.logout()
  const dir = process.env.OPENSANDBOX_PROTOCOL_DIR
  runExamples(dir)
  await boundaries(user.opts)
  // 只记录清单内的路由模板，不持久化真实 ID、请求头、查询参数或正文。
  const patterns = [...expected].map(route => [route, new RegExp('^' + route.split('/').map(
    part => part.startsWith('{') ? '[^/]+' : part.replaceAll('.', '\\.')
  ).join('/') + '$')])
  const seen = new Set()
  channel('undici:request:headers').subscribe(({ request }) => {
    if (String(request.origin) !== root) return
    const key = request.method + ' ' + request.path.split('?')[0]
    for (const [route, pattern] of patterns) {
      if (pattern.test(key)) seen.add(route)
    }
  })
  process.on('exit', () => writeFileSync(join(dir, 'routes.json'), JSON.stringify([...seen])))
}

if (process.argv[1] === join(runtime, matrix.suites.sdk)) {
  await observe()
} else {
  checkContract()
  if (process.argv.includes('--live')) {
    const dir = mkdtempSync(join(tmpdir(), 'opensandbox-contract-'))
    try {
      execFileSync('bash', ['tests/accept.sh', 'sdk'], {
        cwd: runtime, stdio: 'inherit',
        env: { ...process.env, OPENSANDBOX_PROTOCOL_DIR: dir, NODE_OPTIONS: '--import=' + import.meta.url }
      })
      const seen = new Set(JSON.parse(readFileSync(join(dir, 'routes.json'), 'utf8')))
      assert.deepEqual([...expected].filter(route => !seen.has(route)), [], '未观察到以下 SDK 路由')
      console.log('PASS SDK 真实请求 · %d 条方法与路由', seen.size)
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  }
}
