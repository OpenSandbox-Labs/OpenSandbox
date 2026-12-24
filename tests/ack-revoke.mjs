// J13/J14。临时 API Key 在副本 A 轮换一次，旧 SDK、两种 MCP 传输和子任务留在副本 B。
import { Sandbox } from '@e2b/code-interpreter'
import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js'
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js'
import { execFileSync } from 'node:child_process'
import { randomBytes } from 'node:crypto'
import { once } from 'node:events'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import https from 'node:https'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { assert, client, request, root, save, testReplica, until } from './runtime.mjs'

const proof = { checks: [] }
let stage = '测试空间与副本'
const marker = randomBytes(24).toString('hex')
const suffix = randomBytes(6).toString('hex')
const domain = 'revoke-' + suffix + '.test'
const tls = process.env.OPENSANDBOX_TLS_PORT
const secretValues = [marker]
const keyHeader = item => ({ 'x-api-key': item.secret })
function clean(value) {
  const raw = JSON.stringify(value)
  assert.ok(!secretValues.some(v => raw.includes(v)))
}
function pass(text) {
  proof.checks.push(text)
  console.log('PASS ' + text)
}

// 只给本次随机域名签发临时测试证书，不读取宿主证书库或修改信任配置。
function certificate() {
  const cwd = mkdtempSync(join(tmpdir(), 'revoke-'))
  const ssl = (...args) => execFileSync('openssl', args, { cwd, stdio: 'pipe' })
  const pem = name => readFileSync(join(cwd, name), 'utf8')
  try {
    ssl('req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-subj', '/CN=test-ca', '-days', '1',
      '-keyout', 'ca.key', '-out', 'ca.pem')
    ssl('req', '-newkey', 'rsa:2048', '-nodes', '-subj', '/CN=*.' + domain,
      '-addext', 'subjectAltName=DNS:*.' + domain, '-keyout', 'tls.key', '-out', 'tls.req')
    ssl('x509', '-req', '-in', 'tls.req', '-days', '1', '-copy_extensions', 'copy', '-CA', 'ca.pem',
      '-CAkey', 'ca.key', '-CAcreateserial', '-out', 'tls.pem')
    return { ca: pem('ca.pem'), binding: {
      name: '*.' + domain, tls: '1.3', certificate: pem('tls.pem'), privateKey: pem('tls.key')
    } }
  } finally {
    rmSync(cwd, { recursive: true, force: true })
  }
}
async function run() {
  assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_[a-f0-9]{12}$/)
  assert.equal(root, 'http://127.0.0.1:' + process.env.OPENSANDBOX_PORT)
  assert.match(tls, /^[1-5][0-9]{4}$/)
  const second = await testReplica()
  assert.notEqual(root, second)
  const [owner, other, viewer] = await Promise.all(['demo', 'other', 'viewer'].map(client))
  const before = await owner.quota()
  assert.equal(before.sessions, 0)
  const { ca, binding } = certificate()
  const clients = []
  let site, key, sid, snap, term, sse, child, wait, revoked
  secretValues.push(owner.opts.apiKey, other.opts.apiKey, owner.login['x-opensandbox-session'], binding.privateKey.split('\n')[1])
  const ms = () => Math.round(performance.now() - revoked)
  const options = item => ({ ...owner.opts, apiKey: item.secret, apiUrl: second, sandboxUrl: second,
    retries: 0, requestTimeoutMs: 240_000, timeoutMs: 1_800_000 })
  const api = async (path, headers, status, body, method = body ? 'POST' : 'GET') => {
    const url = new URL(path, second)
    assert.equal(url.origin, second)
    const res = await fetch(url, { method, redirect: 'error', signal: AbortSignal.timeout(300_000),
      headers: { ...headers, 'content-type': 'application/json' }, body: JSON.stringify(body) })
    const raw = await res.text()
    if (res.status !== status) throw Object.assign(new Error(), { status: res.status })
    if (status >= 400) clean(raw)
    return res.headers.get('content-type')?.includes('application/json') ? JSON.parse(raw) : raw
  }
  function open(path, token, method = 'GET') {
    const host = '8070-' + sid + '.' + domain
    return new Promise((resolve, reject) => {
      const req = https.request({ hostname: '127.0.0.1', servername: host, port: tls, ca, agent: false, method, path,
        headers: { host: host + ':' + tls, 'e2b-traffic-access-token': token } }, resolve)
      req.on('error', reject)
      req.setTimeout(90_000, () => req.destroy(new Error()))
      req.end()
    })
  }
  async function port(token, status, method) {
    const res = await open('/health', token, method)
    const chunks = []
    for await (const data of res) chunks.push(data)
    assert.equal(res.statusCode, status)
    const text = Buffer.concat(chunks).toString()
    clean(text)
    if (status === 200) assert.equal(JSON.parse(text).status, 'up')
  }
  async function actor(transport) {
    const agent = new Client({ name: 'revoke-test', version: '1.0.0' })
    clients.push(agent)
    await agent.connect(transport)
    return agent
  }
  const invoke = (agent, name, args = {}) => agent.callTool({ name, arguments: { sandboxID: sid, ...args } })
  try {
    stage = '临时密钥与工作区隔离'
    site = await owner.ui('domains', binding)
    key = await owner.ui('keys', { description: '跨副本撤权' })
    secretValues.push(key.secret)
    const headers = keyHeader(key)
    const created = await request('/sandboxes', headers, { templateID: 'node', timeout: 1800, idleSeconds: 1800,
      memoryMB: 512, envVars: { PARENT_ONLY: marker }, network: { allowedPorts: [8070] } })
    sid = created.sandboxID
    const path = '/sandboxes/' + sid, tasks = path + '/subtasks'
    const box = await Sandbox.connect(sid, options(key))
    secretValues.push(box.envdAccessToken, box.trafficAccessToken)
    const envd = { 'e2b-sandbox-id': sid, 'x-access-token': box.envdAccessToken }
    assert.equal((await api(path, headers, 200)).state, 'running')
    await api(path, { 'x-api-key': other.opts.apiKey }, 404)
    assert.equal(await api('/health', envd, 200), true)
    await box.files.write('/home/user/private.txt', marker)
    const cell = await box.runCode('let kept = 41; kept + 1', { language: 'javascript' })
    assert.equal(cell.text, '42')
    const parent = await box.commands.run('test -n "$PARENT_ONLY" && test -z "$E2B_API_KEY$KUBECONFIG$OPENSANDBOX_STATE"')
    assert.equal(parent.exitCode, 0)
    const probe = await api(tasks, headers, 200, { argv: ['/bin/sh', '-c',
      'test -z "$PARENT_ONLY$E2B_API_KEY$KUBECONFIG$OPENSANDBOX_STATE" && test ! -e private.txt && printf isolated'] })
    clean(probe)
    assert.ok(probe.reclaimed && probe.exitCode === 0 && probe.stdout === 'isolated')
    pass('B 复用 A 创建的实例，其他工作区不可见，私有子任务未继承父文件、变量或测试访问凭据')

    stage = 'SDK 创建文件系统快照'
    const point = await box.createSnapshot({ name: 'revoke-' + suffix, mode: 'filesystem', requestTimeoutMs: 240_000 })
    snap = '/snapshots/' + encodeURIComponent(point.snapshotId)
    const snapshot = await api(snap, headers, 200)
    assert.equal(snapshot.mode, 'filesystem')
    clean(snapshot)
    await api(snap, { 'x-api-key': other.opts.apiKey }, 404)
    stage = 'SDK 签名下载链接'
    const file = '/home/user/private.txt'
    const signed = await box.downloadUrl(file, { useSignatureExpiration: 900 })
    const signature = new URL(signed).searchParams.get('signature')
    assert.ok(signature)
    secretValues.push(signature, encodeURIComponent(signature))
    await api(path + '/file-links', headers, 201, { method: 'GET', path: file, sdkUrl: signed })
    assert.equal(await api(signed, {}, 200), marker)
    stage = '端口分享与业务应用'
    const share = await api(path + '/ports/8070/links', headers, 201, { expiresIn: 900 })
    secretValues.push(share.token)
    const preview = { 'x-opensandbox-share': share.token }
    await box.files.write('/home/user/service.cjs', readFileSync(new URL('./service-app.cjs', import.meta.url)))
    const app = await box.commands.run('exec node service.cjs', { background: true, timeoutMs: 0 })
    await app.disconnect()
    // 证书路由每三秒刷新，等待只使用无副作用的健康读取。
    await until(async () => {
      const r = await open('/health', box.trafficAccessToken).catch(() => null)
      if (!r) return false
      r.resume()
      return r.statusCode === 200
    }, '业务端口就绪', 30)
    await port(share.token, 200)
    await port(share.token, 403, 'POST')
    await api('/shared-preview', preview, 200)
    await api(path, { 'x-api-key': share.token }, 401)
    pass('旧身份可读取快照、SDK 签名文件和授权端口，分享令牌不能写端口或进入控制面')

    stage = '双传输 MCP 与待交付子任务'
    const http = await actor(new StreamableHTTPClientTransport(new URL(second + '/mcp'),
      { requestInit: { headers: { authorization: 'Bearer ' + key.secret }, redirect: 'error' } }))
    const stdio = await actor(new StdioClientTransport({ command: resolve('target/debug/opensandbox'), args: ['mcp'],
      env: { OPENSANDBOX_MCP_URL: second + '/mcp', E2B_API_KEY: key.secret }, stderr: 'ignore' }))
    for (const agent of clients) {
      const status = await invoke(agent, 'sandbox_status')
      clean(status)
      assert.equal(status.structuredContent.state, 'running')
    }
    const job = (await invoke(http, 'command_run', { command: 'cat private.txt; sleep 600', background: true })).structuredContent
    assert.ok(job.pid)
    await until(async () => (await invoke(stdio, 'command_logs', { pid: job.pid })).structuredContent.stdout === marker,
      '旧身份可以读取命令输出', 10)
    // 先等子实例启动，避免把冷启动算进活动连接撤权时延。轮换后不得发布任何命令回包或输出文件。
    const delayed = { argv: ['/bin/sh', '-c', 'printf blocked > forbidden; sleep 25; cat forbidden'],
      outputs: ['forbidden'], timeoutSeconds: 30 }
    let childDone = false
    child = api(tasks, headers, 403, delayed).finally(() => {
      childDone = true
      if (revoked) proof.childReplyMs = ms()
    })
    child.catch(() => {})
    const running = await until(async () => {
      assert.ok(!childDone)
      return (await viewer.ui('sandboxes')).find(s =>
        s.clientID === 'demo' && s.sandboxID !== sid && s.state === 'running' && s.visibility === 'private')
    }, '独立子任务启动', 240)
    await api('/sandboxes/' + running.sandboxID, headers, 404)

    stage = '建立终端和端口长流'
    let output = '', ptyClosed = false
    term = await box.pty.create({ rows: 24, cols: 80, timeoutMs: 0, onData: data => { output += Buffer.from(data) } })
    const input = line => Buffer.from(line + '\n')
    const terminal = term.wait().then(() => false, () => {
      ptyClosed = true
      proof.ptyClosedMs = ms()
      return true
    })
    await box.pty.sendInput(term.pid, input('printf "ready=%s\\n" "$((40+2))"'))
    await until(() => output.includes('ready=42'), 'PTY 交互', 10)
    sse = await open('/live', box.trafficAccessToken)
    sse.on('error', () => {})
    sse.on('close', () => { proof.sseClosedMs = ms() })
    assert.equal(sse.statusCode, 200)
    assert.match((await once(sse, 'data'))[0].toString(), /data: open/)
    // 单实例队列共有四个位置。控制台配额查询不占用它们，能证明四条路径在同一时刻已受理。
    let waitDone = false
    wait = invoke(http, 'command_wait', { pid: job.pid, waitSeconds: 7 }).finally(() => {
      waitDone = true
      if (revoked) proof.mcpReplyMs = ms()
    })
    wait.catch(() => {})
    await until(async () => (await owner.quota()).concurrency === 4, '子任务、PTY、SSE 和 MCP 等待已并发受理', 6)
    assert.ok(!sse.destroyed && !ptyClosed && !childDone && !waitDone)

    stage = '一次轮换与已有连接'
    revoked = performance.now()
    const replacement = await owner.ui('keys/' + key.id + '/reset', {})
    assert.ok(replacement.id === key.id && replacement.secret && replacement.secret !== key.secret)
    secretValues.push(replacement.secret)
    const fresh = keyHeader(replacement)
    proof.resetMs = ms()
    // 不等待空闲流的周期检查。旧控制密钥和数据令牌必须从轮换后的第一次请求起失效。
    await api(path, headers, 401)
    await api('/health', envd, 404)
    await assert.rejects(box.pty.sendInput(term.pid, input('touch denied-pty')))
    proof.oldAccessDeniedMs = ms()
    await until(() => sse.destroyed && ptyClosed, '轮换后关闭旧读者', 9)
    assert.ok(await terminal)
    assert.ok(proof.ptyClosedMs >= 0 && proof.sseClosedMs >= 0)
    const held = await wait
    clean(held)
    assert.ok(held.isError && held.structuredContent.error.code === 401 && held.structuredContent.stdout === undefined)
    const blocked = await child
    assert.ok(blocked.code === 403 && !blocked.artifacts && !blocked.stdout)
    const receipt = (await viewer.ui('governance?sid=' + running.sandboxID)).receipts[0]
    assert.equal(receipt.phase, 'done')
    assert.ok(!(await viewer.ui('sandboxes')).some(s => s.sandboxID === running.sandboxID))
    proof.pending = { mcpError: held.structuredContent.error.code, subtaskStatus: blocked.code, receipt: receipt.phase }
    pass('单次轮换关闭 PTY 读者和 TLS SSE，MCP 等待拒绝交付日志，子任务失权并回收')

    stage = '旧身份与派生凭据拒绝'
    await api(snap, headers, 401)
    await api(path + '/snapshots', headers, 401, { mode: 'filesystem' })
    await api(tasks, headers, 401, { argv: ['/bin/true'] })
    await api(signed, {}, 404)
    await api('/shared-preview', preview, 404)
    await port(box.trafficAccessToken, 404)
    await port(share.token, 404)
    await assert.rejects(invoke(http, 'sandbox_status'), e => e.code === 401)
    // stdio 桥只承诺未确认，不向客户端虚构原 HTTP 错误码。
    await assert.rejects(invoke(stdio, 'sandbox_status'), e => e.code === -32000)
    await assert.rejects(box.files.read(file))
    await assert.rejects(box.files.write('/home/user/denied-file', 'blocked'))
    await assert.rejects(box.commands.run('touch denied-exec'))
    await assert.rejects(box.runCode('kept = 0', { language: 'javascript' }))
    pass('旧 API、SDK、快照、子任务、MCP 两种传输、签名下载及端口分享均不能继续访问')

    stage = '轮换后可用性和凭据保护'
    const active = await Sandbox.connect(sid, options(replacement))
    secretValues.push(active.envdAccessToken, active.trafficAccessToken)
    const newInfo = await api(path, fresh, 200)
    assert.equal(newInfo.generation, created.generation)
    assert.equal((await api(snap, fresh, 200)).mode, 'filesystem')
    assert.equal(await active.files.read(file), marker)
    assert.equal((await active.runCode('kept', { language: 'javascript' })).text, '41')
    for (const file of ['denied-file', 'denied-exec', 'denied-pty', 'subtasks']) assert.equal(await active.files.exists(file), false)
    // 撤销的是读写权。PTY 和普通后台命令仍由实例持有，新身份可以接续或终止它们。
    const closedOutput = output
    await active.pty.sendInput(term.pid, input('echo resumed > after-reset'))
    await until(() => active.files.exists('after-reset'), '新身份接续 PTY', 10)
    assert.equal(output, closedOutput)
    assert.equal(await active.pty.kill(term.pid), true)
    assert.equal(await active.commands.kill(job.pid), true)
    await port(active.trafficAccessToken, 200)
    const current = await actor(new StreamableHTTPClientTransport(new URL(second + '/mcp'),
      { requestInit: { headers: { authorization: 'Bearer ' + replacement.secret }, redirect: 'error' } }))
    assert.equal((await invoke(current, 'sandbox_status')).structuredContent.state, 'running')
    for (const kind of ['requests', 'events']) {
      const rows = await owner.ui(kind + '?q=' + sid)
      assert.ok(rows.length)
      clean(rows)
    }
    pass('新凭据接续原内存、文件和终端，未发现旧写入或越权产物，请求和事件记录未回显测试凭据')
  } finally {
    sse?.destroy()
    await term?.disconnect().catch(() => {})
    const closed = await Promise.allSettled(clients.map(c => c.close()))
    if (key) await owner.ui('keys/' + key.id, undefined, 'DELETE')
    await Promise.allSettled([child, wait])
    if (sid) await request('/sandboxes/' + sid, owner.login, undefined, 'DELETE', [404])
    if (snap) await request(snap, owner.login, undefined, 'DELETE', [404])
    if (site) await owner.ui('domains/' + site.id, undefined, 'DELETE')
    const fields = ['sessions', 'active', 'concurrency', 'cpuCount', 'memoryMB', 'diskSizeMB', 'keys', 'snapshots', 'domains']
    await until(async () => {
      const now = await owner.quota()
      return fields.every(k => Number.isFinite(now[k]) && now[k] === before[k])
    }, '实例、凭据、快照和连接额度归还', 30)
    await Promise.all([owner, other, viewer].map(c => c.logout()))
    proof.released = true
    assert.ok(closed.every(r => r.status === 'fulfilled'))
  }
}

try {
  await run()
  proof.ok = true
} catch (e) {
  // 失败记录不包含 SDK 异常原文、断言实参、域名、会话标识或令牌。
  proof.ok = false
  proof.failure = { stage, status: Number.isInteger(e.status) ? e.status : undefined,
    type: /^[A-Za-z]{1,32}Error$/.test(e.name) ? e.name : undefined,
    line: Number(e.stack?.match(/ack-revoke\.mjs:(\d+)/)?.[1]) || undefined }
  console.error('FAIL ' + JSON.stringify(proof.failure))
}
save('ack-revoke', proof)
// 与官方 SDK 验收入口一致。已逐项等待业务清理并同步写入回执，不让客户端遗留的计时器拖住整套回归。
process.exit(proof.ok ? 0 : 1)
