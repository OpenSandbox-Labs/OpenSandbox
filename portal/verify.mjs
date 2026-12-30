import fs from 'node:fs'
import assert from 'node:assert/strict'

process.chdir('.vitepress/dist')
const pages = fs
  .readdirSync('.', { recursive: true })
  .filter((file) => file.endsWith('.html') && file !== '404.html')
const targets = new Set()
const sectionsLinked = new Set()
const routes = new Map()
const pagePath = url => !url || url.endsWith('/') ? url + 'index.html' : url
for (const file of pages) {
  const counterpart = file.startsWith('zh/') ? file.slice(3) : 'zh/' + file
  assert.ok(fs.existsSync(counterpart), 'Missing translation: ' + counterpart)
  const html = fs.readFileSync(file, 'utf8')
  assert.ok(
    html.includes('OpenSandbox/edit/main/'),
    'Missing edit link: ' + file,
  )
  const links = new Set()
  routes.set(file, links)
  // 同时检查主题导航、语言切换、脚本和静态图片，补足正文链接以外的覆盖。
  for (const [, link] of html.matchAll(
    /(?:href|src)="\/OpenSandbox\/docs\/([^"?]*)/g,
  )) {
    const target = decodeURI(link)
    const pathname = pagePath(target.split('#')[0])
    targets.add(pathname)
    if (pathname.endsWith('.html') && pathname.startsWith('zh/') === file.startsWith('zh/'))
      links.add(pathname)
    // 页面存在也可能跳不到指定配置项，尤其是中文标题里的标点发生变化时。
    if (target.includes('#')) sectionsLinked.add(target)
  }
}
for (const target of targets) verifyTarget(target)
for (const link of sectionsLinked) verifyTarget(link)
// 直接输网址能打开，也要能从对应语言的文档首页一路点过去。
const reachable = new Set(['index.html', 'zh/index.html'])
for (const file of reachable)
  for (const next of routes.get(file)) reachable.add(next)
assert.deepEqual(pages.filter(file => !reachable.has(file)), [], 'Unlinked pages')
for (const lang of ['root', 'zh']) {
  assert.ok(
    fs
      .readdirSync('assets/chunks')
      .some((file) => file.startsWith('@localSearchIndex' + lang + '.')),
    'Missing search index: ' + lang,
  )
  const sdk = fs.readFileSync(
    (lang === 'root' ? '' : 'zh/') + 'sdk/index.html',
    'utf8',
  )
  assert.ok(
    sdk.includes('vp-code-group') && sdk.includes('class="copy"'),
    'Missing SDK tabs or copy buttons: ' + lang,
  )
}
console.log(
  'Verified ' + pages.length + ' pages and ' + targets.size + ' local targets',
)
// 官网正文也会直达文档章节。侧栏和站外入口都要核对构建后的文件及片段。
function verifyTarget(link) {
  const [url, fragment] = link.split('#')
  const file = pagePath(url)
  assert.ok(fs.existsSync(file), 'Missing target: ' + link)
  if (fragment)
    assert.ok(
      fs.readFileSync(file, 'utf8').includes('id="' + fragment + '"'),
      'Missing section ' + link,
    )
}
const navigation = JSON.parse(fs.readFileSync('../navigation.json', 'utf8'))
for (const groups of Object.values(navigation)) {
  for (const { items } of groups) {
    for (const { link } of items) verifyTarget(link.slice(1))
  }
}
// 同一份手册按章节拆页，编辑链接仍须指向对应语言的原始文件。
const sections = JSON.parse(fs.readFileSync('../../sections.json', 'utf8'))
for (const [name, ids] of Object.entries(sections)) {
  for (const prefix of ['', 'zh/']) {
    const source =
      'portal/manual-source/' + (prefix ? '' : 'en/') + name + '.md'
    for (const id of ids) {
      const file = prefix + 'manual/' + id + '.html'
      const html = fs.readFileSync(file, 'utf8')
      assert.ok(
        decodeURI(html.match(/href="[^"]+\/edit\/main\/([^"]+)"/)[1]) ===
          source,
        'Wrong manual source: ' + file,
      )
    }
  }
}

// 官网特性卡必须直达双语技术章节，避免页面存在但链接落在教程或页首。
const home = fs.readFileSync('../../../site/index.html', 'utf8')
assert.ok(home.includes('src="./docs/overview.svg"'))
for (const [, link] of home.matchAll(/(?:href|src)="\.\/docs\/([^"]+)"/g))
  verifyTarget(link)
const cards = [...home.matchAll(/<article>.*?<h3><a href="\.\/docs\/([^"]+)"/g)]
assert.equal(cards.length, 9)
const targetsByName = new Set()
for (const [, link] of cards) {
  const [path, id] = link.split('#')
  assert.match(id, /^topic-/)
  assert.doesNotMatch(path, /^(manual|guides)\//)
  verifyTarget('zh/' + link)
  targetsByName.add(link)
}
assert.equal(targetsByName.size, cards.length)
