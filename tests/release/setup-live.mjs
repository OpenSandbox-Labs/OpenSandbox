// 专供全新一次性部署。链接由标准输入传入，不把登录票据和密钥写到测试日志。
import { chromium } from 'playwright-core'
import { readFileSync } from 'node:fs'
import assert from 'node:assert/strict'
const root = process.env.OPENSANDBOX_URL
assert.match(root, /^http:\/\/127\.0\.0\.1:\d+$/)
const ticket = new URL(readFileSync(0, 'utf8').trim()).hash
assert.ok(ticket.startsWith('#login='))
const browser = await chromium.launch({executablePath:process.env.OPENSANDBOX_CHROME || '/usr/bin/chromium'})
try {
  const page = await browser.newPage({locale:'en'})
  page.setDefaultTimeout(10000)
  await page.goto(root + '/admin' + ticket)
  await page.locator('input[type=email]').fill('owner@example.org')
  await page.locator('input[type=text]').fill('First workspace')
  const pending = page.waitForResponse(r=>r.url()===root+'/admin/api/setup')
  await page.locator('button[type=submit]').click()
  const res = await pending
  assert.equal(res.status(),200)
  const {adminToken,apiKey} = await res.json()
  assert.ok(adminToken.startsWith('ops_') && apiKey.startsWith('e2b_'))
  await page.getByText(apiKey,{exact:true}).waitFor()
  await page.reload()
  await page.locator('header').first().waitFor()
  const content=await page.locator('body').innerText()
  assert.ok(!content.includes(apiKey) && !content.includes(adminToken))
  console.log('PASS first login')
  process.env.E2B_API_KEY=apiKey
  await import('../quickstart.mjs')
} finally { await browser.close() }
