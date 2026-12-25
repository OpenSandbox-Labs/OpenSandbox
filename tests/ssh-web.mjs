import { chromium } from 'playwright-core'
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { assert, client, root } from './runtime.mjs'

const { OPENSANDBOX_SSH_FILE:file, OPENSANDBOX_REPORT_DIR:dir, OPENSANDBOX_SSH_DUPLICATE } = process.env
const duplicate = OPENSANDBOX_SSH_DUPLICATE === '1'
const endpoint = root+'/admin/api/workers/ssh'
let browser, stage = '检查隔离环境与输入'
try {
  assert.match(process.env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
  assert.ok(!duplicate || file)
  let input = {ip:'192.0.2.1',port:65536,username:'root',password:'invalid'}
  if (file) {
    const info = statSync(file)
    assert.ok(info.isFile() && (info.mode & 0o777) === 0o600)
    input = JSON.parse(readFileSync(file,'utf8'))
    assert.ok(input.ip && input.ip===process.env.OPENSANDBOX_DISPOSABLE_SSH_IP)
    if (!duplicate) mkdirSync(dir,{recursive:true})
  }
  const admin = await client('admin')
  // 双机专项单建远端池，避免调度到本机也被计为远端成功。
  const pool = file && !duplicate
    ? (await admin.ui('pools',{name:'SSH 验收池',kind:'gvisor'})).id
    : file ? process.env.OPENSANDBOX_SSH_TEST_POOL : 'pool-local'
  if (file) assert.match(pool,/^pool-[a-f0-9]{20}$/)
  const nodes = async () => (await admin.ui('pools')).find(p=>p.id===pool).nodes
  const before = await nodes()
  stage = '管理员登录与表单填写'
  const executablePath = [process.env.OPENSANDBOX_CHROME,'/usr/bin/google-chrome','/usr/bin/chromium','/snap/bin/chromium'].find(p=>p&&existsSync(p))
  browser = await chromium.launch({executablePath})
  const page = await browser.newPage({locale:'zh-CN'})
  let attempts = 0
  // 无凭据时即使浏览器校验失效，也不能让安装请求到达服务端。
  await page.route('**/*',route=>{
    const req = route.request()
    if (new URL(req.url()).origin !== root) return route.abort()
    if (req.url()===endpoint && req.method()==='POST') {
      attempts++
      if (!file) return route.abort()
    }
    return route.continue()
  })
  const {ticket} = await admin.api('/admin/tickets',{role:'admin'})
  await page.goto(root+'/admin/pools?tab=pools#login='+ticket)
  await page.getByRole('button',{name:'添加 Worker'}).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByLabel('资源池').selectOption(pool)
  if (dir && !file) {
    mkdirSync(dir,{recursive:true})
    await dialog.screenshot({path:dir+"/ssh-form.png",animations:"disabled"})
  }
  await dialog.getByLabel('IP 地址').fill(input.ip)
  const port = dialog.getByLabel('SSH 端口')
  await port.fill(String(input.port ?? 22))
  await dialog.getByLabel('用户名').fill(input.username)
  const password = dialog.getByLabel('密码')
  await password.fill(input.password)
  const submit = dialog.getByRole('button',{name:'安装并加入'})
  if (!file) {
    stage = '非法端口校验'
    await submit.click()
    assert.ok(await port.evaluate(el=>el.validity.rangeOverflow && el.matches(':invalid')))
    assert.equal(attempts,0)
    console.log('PASS SSH 非法端口阻止提交，未执行安装')
  } else {
    stage = duplicate ? '重复接入拒绝' : '提交安装'
    const [response] = await Promise.all([
      page.waitForResponse(r=>r.url()===endpoint && r.request().method()==='POST'),
      submit.click()
    ])
    assert.equal(attempts,1)
    if (duplicate) {
      assert.equal(response.status(),409)
      await dialog.getByRole('alert').waitFor()
      assert.ok((await password.inputValue())==='')
      assert.equal((await nodes()).length,before.length)
      console.log('PASS SSH 重复接入被拒绝，节点数未变')
    } else {
      assert.ok(response.ok())
      const job = await response.json()
      assert.ok(job.node && job.pool===pool)
      stage = '等待安装就绪'
      const ready = page.getByText('Worker '+job.node+' 已就绪，所属资源池 '+pool,{exact:true})
      await ready.or(dialog.getByRole('alert')).first().waitFor({timeout:900000})
      assert.ok(await ready.isVisible())
      stage = '核对资源池与保存节点编号'
      const after = await nodes()
      assert.equal(after.length,before.length+1)
      assert.ok(after.some(n=>n.id===job.node && n.online && n.schedulable))
      assert.ok(!before.some(n=>n.id===job.node))
      writeFileSync(dir+'/ssh-ui-pool.txt',pool+'\n',{mode:0o600})
      writeFileSync(dir+'/ssh-ui-node.txt',job.node+'\n',{mode:0o600})
      console.log('PASS SSH 安装就绪，资源池新增一个可调度节点')
    }
  }
} catch {
  // Playwright 错误可能包含 fill 参数、登录票据或响应内容。
  console.error('FAIL SSH 控制台验收 · '+stage)
  process.exitCode = 1
} finally {
  await browser?.close().catch(()=>{process.exitCode=1})
}
