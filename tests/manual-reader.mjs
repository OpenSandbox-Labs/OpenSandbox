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
const version = 'v' + readFileSync(new URL('../Cargo.toml', import.meta.url), 'utf8')
  .match(/^version = "([0-9.]+)"/m)[1]
assert.ok(
  existsSync(resolve(dist, 'index.html')),
  'Run npm run build --prefix portal first',
)
const types = {
  '.txt': 'text/plain; charset=utf-8',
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
    const section = page.locator('.outline-link').last()
    const anchor = await section.getAttribute('href')
    await section.click()
    const destination = root + prefix + 'manual/auto.html' + anchor
    await page.waitForURL(destination)
    await page.reload()
    await page.waitForURL(destination)
    await page.locator(anchor).waitFor()
  }
  await page.goto(root + 'guides/e2b.html')
  await page.locator('.outline-link').first().waitFor()
  const sidebar = page.locator('.VPSidebar')
  assert.equal(await sidebar.locator('.VPSidebarItem.level-0').count(), 16)
  await sidebar.getByText('Find a setting', { exact: true }).waitFor()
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
    .filter({ hasText: version })
  await versions.hover()
  await versions.getByText('v1.1 · Archive').waitFor()
  assert.equal(
    await versions.locator('a').last().getAttribute('href'),
    'https://github.com/OpenSandbox-Labs/OpenSandbox/tree/v1.1/docs',
  )
  assert.equal(await versions.locator('a').first().getAttribute('href'), base)
  await sidebar.getByText('Introduction', { exact: true }).click()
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
  // 保留旧版 56 个主题的逐项验收，同时检查官网全部双语文章与实际剪贴板。
  const topics = `compat keys qos quota create new connect list kill pause timeout env metadata git
    market template build pool commands run stream background pty stop files read transfer stat
    watch code run-code contexts results analysis code-stream languages charts http custom-domain
    private network audit headers credential-limits update-network install auth cli-kill cli-run
    storage-errors append-volume snapshot monitor events log-config cost`.split(/\s+/)
  const index = JSON.parse(readFileSync(new URL('../portal/sections.json', import.meta.url)))
  const articles = Object.values(index).flat()
  assert.equal(new Set(topics).size, 56)
  assert.equal(new Set(articles).size, 83)
  for (const topic of topics) assert.ok(articles.includes(topic), topic)
  // 从首页实际进入配置目录，同时覆盖脚本加载前的静态内容和加载后的筛选。
  for (const prefix of ['', 'zh/']) {
    const path = root + prefix + 'configuration/'
    await page.goto(root + prefix)
    await page.locator('.vp-doc a[href="' + base + prefix + 'configuration/"]').click()
    await page.waitForURL(path)
    const field = page.locator('.directory-filter input')
    const rows = page.locator('.vp-doc tbody tr:visible')
    await field.waitFor()
    const total = await rows.count()
    assert.ok(total > 20)
    for (const [term, target] of [
      ['timeoutMs', 'sandbox'],
      [prefix ? '超卖' : 'overcommit', 'console'],
      ['opensandbox_port', 'host'],
    ]) {
      await field.fill(term)
      assert.equal(await rows.count(), 1, term)
      const link = rows.locator('a')
      const href = await link.getAttribute('href')
      assert.ok(href.startsWith(base + prefix + 'configuration/' + target + '.html#'))
      await link.click()
      await page.waitForURL(new URL(href, root).href)
      await page.locator('#' + decodeURIComponent(new URL(page.url()).hash.slice(1))).waitFor()
      await page.goto(path)
    }
    await field.fill('unmatched-setting')
    assert.equal(await rows.count(), 0)
    await page.locator('.directory-filter button').click()
    assert.equal(await rows.count(), total)
    await page.setViewportSize({ width: 375, height: 740 })
    await field.fill('OPENSANDBOX_CHECKPOINT_INTERVAL_SECONDS')
    assert.equal(await rows.count(), 1)
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth))
    await page.setViewportSize({ width: 1440, height: 900 })
    await page.goto(root + prefix + 'manual/auto.html')
    const details = page.locator('.vp-doc details').last()
    assert.equal(await details.evaluate(el => el.open), false)
    await details.locator('summary').click()
    await details.locator('pre:visible').first().waitFor()
  }
  // GitHub Pages 直接访问目录时需要真实的 index.html，不能只检查已生成的文章。
  for (const prefix of ['', 'zh/']) {
    const route = prefix + 'manual/'
    assert.equal((await page.goto(root + route)).status(), 200, route)
    await heading.filter({ hasText: prefix ? '用户手册' : 'User guide' }).waitFor()
    const links = await page.locator('.vp-doc a:not(.header-anchor)').evaluateAll(
      nodes => nodes.map(node => node.href),
    )
    assert.deepEqual(links.sort(), articles.map(id => root + route + id + '.html').sort())
    const filter = page.locator('.directory-filter input')
    await filter.fill(prefix ? '挂载' : 'mount')
    const visible = page.locator('.vp-doc li:visible a')
    assert.ok(await visible.count() > 0 && await visible.count() < articles.length)
    await page.locator('.vp-doc li:visible a[href$="/mount.html"]').waitFor()
    await filter.press('Escape')
    assert.equal(await visible.count(), articles.length)
    const section = '#volumes-and-snapshots'
    await page.locator('.outline-link[href="' + section + '"]').click()
    await page.waitForURL(root + route + section)
    await switchLanguage(prefix ? 'English' : '简体中文', (prefix ? 'manual/' : 'zh/manual/') + section)
    await page.locator(section).waitFor()
    for (const id of articles) {
      const path = prefix + 'manual/' + id
      const original = readFileSync(resolve(dist, 'markdown', path + '.md.txt'), 'utf8')
      assert.ok(original.startsWith('# '), path)
      await page.goto(root + path + '.html')
      const copy = page.locator('.copy-article button')
      await copy.waitFor()
      const name = (await heading.innerText()).replace(/\u200b/g, '').trim()
      assert.ok(name.length && original.split('\n')[0].replace(/[`*]/g, '').includes(name), path + ' ' + name)
      await copy.click()
      await page.waitForFunction(
        async text => (await navigator.clipboard.readText()).replace(/\r\n/g, '\n') === text,
        original,
      )
    }
  }
  assert.deepEqual(errors, [])
  console.log('PASS 56 个对照主题与 83 篇双语手册全文复制、目录、搜索和锚点刷新、示例复制')
  console.log(
    'Portal browser checks passed: bilingual search, locale routing, navigation, outline, clipboard, SDK tabs, edit and version links',
  )
} finally {
  await browser.close()
  server.close()
}
