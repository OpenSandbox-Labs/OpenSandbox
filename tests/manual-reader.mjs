import assert from 'node:assert/strict'
import { existsSync, readFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { extname, resolve, sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { chromium } from 'playwright-core'

const dist = fileURLToPath(
  new URL('../portal/.vitepress/dist', import.meta.url),
)
const base = '/OpenSandbox/docs/'
assert.ok(
  existsSync(resolve(dist, 'index.html')),
  'Run npm run build --prefix portal first',
)
const types = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript',
  '.css': 'text/css',
  '.svg': 'image/svg+xml',
  '.woff2': 'font/woff2',
  '.json': 'application/json',
}
// 只在实际 Pages 子路径提供静态产物，避免根路径回退掩盖资源链接错误。
const server = createServer((req, res) => {
  const path = decodeURIComponent(new URL(req.url, 'http://localhost').pathname)
  const file = resolve(
    dist,
    path.slice(base.length),
    path.endsWith('/') ? 'index.html' : '',
  )
  if (
    !path.startsWith(base) ||
    !file.startsWith(dist + sep) ||
    !types[extname(file)] ||
    !existsSync(file)
  ) {
    res.writeHead(404).end()
    return
  }
  res
    .writeHead(200, { 'Content-Type': types[extname(file)] })
    .end(readFileSync(file))
})
const executablePath = [
  process.env.OPENSANDBOX_CHROME,
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '/usr/bin/google-chrome',
  '/usr/bin/chromium',
].find((p) => p && existsSync(p))
assert.ok(executablePath, 'Set OPENSANDBOX_CHROME to a Chrome executable')
const browser = await chromium.launch({ executablePath })
try {
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  const root = 'http://127.0.0.1:' + server.address().port + base
  const page = await browser.newPage({
    viewport: { width: 1440, height: 900 },
    permissions: ['clipboard-read', 'clipboard-write'],
  })
  page.setDefaultTimeout(7000)
  const errors = []
  page.on('pageerror', (err) => errors.push(err.message))
  page.on('response', (r) => {
    if (r.status() >= 400) errors.push(r.status() + ' ' + r.url())
  })
  const heading = page.locator('.vp-doc h1')
  async function switchLanguage(label, route) {
    const menu = page.locator('.VPNavBarTranslations')
    await menu.hover()
    await menu.getByText(label, { exact: true }).click()
    await page.waitForURL(root + route)
  }
  async function search(query, prefix) {
    await page.locator('.DocSearch-Button').click()
    await page.locator('.search-input').fill(query)
    const result = page
      .locator('a.result[href*="' + base + prefix + 'manual/auto.html"]')
      .first()
    await result.click()
    await page.waitForURL(root + prefix + 'manual/auto.html*')
    await heading.filter({ hasText: query }).waitFor()
  }
  await page.goto(root + 'guides/e2b.html')
  await page.locator('.outline-link').first().waitFor()
  const sidebar = page.locator('.VPSidebar')
  assert.equal(await sidebar.locator('.VPSidebarItem.level-0').count(), 15)
  const group = page.locator('.vp-code-group').first()
  await group.getByText('TypeScript', { exact: true }).click()
  const code = group.locator('pre:visible code')
  const expected = await code.textContent()
  assert.match(expected, /import { Sandbox } from/)
  await code.hover()
  await group.locator('button.copy:visible').click()
  await page.waitForFunction(
    async (text) =>
      (await navigator.clipboard.readText()).trim() === text.trim(),
    expected,
  )
  await group.getByText('Python', { exact: true }).click()
  assert.match(
    await code.textContent(),
    /from e2b_code_interpreter import Sandbox/,
  )
  const toc = page.locator('.outline-link').first()
  const fragment = await toc.getAttribute('href')
  await toc.click()
  await page.waitForURL(root + 'guides/e2b.html' + fragment)
  await page.locator(fragment).waitFor()
  const versions = page
    .locator('.VPNavBarMenuGroup')
    .filter({ hasText: 'v1.2' })
  await versions.hover()
  await versions.getByText('v1.1 · Archive').waitFor()
  assert.equal(
    await versions.locator('a').last().getAttribute('href'),
    'https://github.com/OpenSandbox-Labs/OpenSandbox/tree/v1.1/docs',
  )
  assert.equal(await versions.locator('a').first().getAttribute('href'), base)
  await sidebar.getByText('Core Concepts', { exact: true }).click()
  await page.waitForURL(root + 'topics/introduction.html#topic-concepts')
  await switchLanguage('简体中文', 'zh/topics/introduction.html#topic-concepts')
  await page.locator('#topic-concepts').waitFor({ state: 'attached' })
  await heading.filter({ hasText: '什么是' }).waitFor()
  await search('配置自动弹性', 'zh/')
  assert.equal(
    decodeURI(await page.locator('.edit-link-button').getAttribute('href')),
    'https://github.com/OpenSandbox-Labs/OpenSandbox/edit/main/portal/manual-source/实例.md',
  )
  await page.goto(root + 'zh/manual/auto.html')
  await switchLanguage('English', 'manual/auto.html')
  await heading.filter({ hasText: 'Configure autoscaling' }).waitFor()
  await page.goto(root + 'manual/prepare.html')
  await search('Configure autoscaling', '')
  assert.equal(
    decodeURI(await page.locator('.edit-link-button').getAttribute('href')),
    'https://github.com/OpenSandbox-Labs/OpenSandbox/edit/main/portal/manual-source/en/实例.md',
  )
  for (const locale of ['', 'zh/']) {
    await page.goto(root + locale + 'manual/sdk.html')
    await page.locator('.outline-link').first().waitFor()
    const tabs = page.locator('.vp-code-group')
    for (const [i, pattern] of [/pip install e2b/, /from e2b import Sandbox/, /python quickstart.py/].entries()) {
      await tabs.nth(i).getByText('Python', { exact: true }).click()
      assert.match(await tabs.nth(i).locator('pre:visible').innerText(), pattern)
    }
    await tabs.last().getByText('Rust', { exact: true }).click()
    assert.match(await tabs.last().locator('pre:visible').innerText(), /opensandbox_sdk/)
    await tabs.last().getByText('Go', { exact: true }).click()
    assert.match(await tabs.last().locator('pre:visible').innerText(), /package main/)
    await page.goto(root + locale + 'manual/options.html')
    await page.locator('.outline-link').first().waitFor()
    assert.match(await tabs.last().locator('pre:visible').innerText(), /class CheckSandbox/)
    await tabs.last().getByText('cURL', { exact: true }).click()
    assert.match(await tabs.last().locator('pre:visible').innerText(), /curl -fsS/)
  }
  assert.deepEqual(errors, [])
  console.log(
    'Portal browser checks passed: bilingual search, locale routing, navigation, outline, clipboard, SDK tabs, edit and version links',
  )
} finally {
  await browser.close()
  server.close()
}
