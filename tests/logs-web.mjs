// 在桌面控制台开关采集，用官方 SDK 生成输出，释放实例后再从页面检索。
import { chromium } from 'playwright-core'
import { Sandbox } from 'e2b'
import { randomUUID } from 'node:crypto'
import { existsSync } from 'node:fs'
import { assert, client, root } from './runtime.mjs'

assert.match(process.env.OPENSANDBOX_NAMESPACE ?? '', /^opensandbox_test_[a-f0-9]{12}$/)
const user = await client()
const path = 'runtime-logs'
const original = (await user.ui(path)).templates.includes('base')
const configure = enabled => user.ui(path, { templateID:'base', enabled }, 'PUT')
const executablePath = [process.env.OPENSANDBOX_CHROME, '/usr/bin/google-chrome', '/usr/bin/chromium', '/snap/bin/chromium'].find(p=>p&&existsSync(p))
const browser = await chromium.launch({ executablePath, headless:true })
let box
try {
  if (original) await configure(false)
  const page = await browser.newPage({locale:"zh-CN", viewport:{ width:1440, height:900 } })
  const { ticket } = await user.api('/ops/tickets', {})
  await page.goto(root+'/sandbox/monitor#login='+ticket)
  const button = (scope,name) => scope.getByRole('button', { name, exact:true })
  await button(page,'运行日志').click()
  await page.getByLabel('日志模板').selectOption('base')
  async function toggle(name, next) {
    await button(page,name).click()
    await button(page.getByRole('dialog'),name).click()
    await button(page,next).waitFor()
  }
  await toggle('开启采集','关闭采集')
  box = await Sandbox.create('base', { ...user.opts, timeoutMs:180000 })
  const marker = randomUUID()
  await box.commands.run("printf '"+marker+"'; printf 'stderr-"+marker+"' >&2")
  await user.remove(box.sandboxId)
  await page.getByLabel('输入完整沙箱 ID').fill(box.sandboxId)
  const output = page.getByText(marker, { exact:true })
  await output.waitFor()
  await page.getByText('stderr-'+marker, { exact:true }).waitFor()
  await page.getByLabel('日志结束时间').fill('2000-01-01T00:00')
  await page.getByText('该时段没有匹配的命令输出').waitFor()
  await page.getByLabel('日志结束时间').fill('')
  await output.waitFor()
  await toggle('关闭采集','开启采集')
  await button(page,'监控指标').click()
  await page.getByLabel('选择模板', { exact:true }).waitFor()
  console.log('桌面运行日志开关、删除后检索、时间筛选、双流输出和监控切换通过')
} finally {
  await browser.close()
  await configure(original)
  if (box) await user.remove(box.sandboxId)
  await user.logout()
}
