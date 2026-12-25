import fs from 'node:fs'
import assert from 'node:assert/strict'

process.chdir('.vitepress/dist')
const pages = fs
  .readdirSync('.', { recursive: true })
  .filter((file) => file.endsWith('.html') && file !== '404.html')
const targets = new Set()
for (const file of pages) {
  const counterpart = file.startsWith('zh/') ? file.slice(3) : 'zh/' + file
  assert.ok(fs.existsSync(counterpart), 'Missing translation: ' + counterpart)
  const html = fs.readFileSync(file, 'utf8')
  assert.ok(
    html.includes('OpenSandbox/edit/main/'),
    'Missing edit link: ' + file,
  )
  // 同时检查主题导航、语言切换、脚本和静态图片，补足正文链接以外的覆盖。
  for (const [, link] of html.matchAll(
    /(?:href|src)="\/OpenSandbox\/docs\/([^"#?]*)/g,
  )) {
    const target = decodeURI(link)
    targets.add(
      !target || target.endsWith('/') ? target + 'index.html' : target,
    )
  }
}
for (const file of targets)
  assert.ok(fs.existsSync(file), 'Missing target: ' + file)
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
// 侧栏是两种语言共用的产品目录，逐条检查最终生成的目标与片段。
const navigation = JSON.parse(fs.readFileSync('../navigation.json', 'utf8'))
for (const groups of Object.values(navigation)) {
  for (const { items } of groups) {
    for (const { link } of items) {
      const [url, fragment] = link.slice(1).split('#')
      const file = url.endsWith('/') ? url + 'index.html' : url
      const body = fs.readFileSync(file, 'utf8')
      if (fragment)
        assert.ok(
          body.includes('id="' + fragment + '"'),
          'Missing section ' + link,
        )
    }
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
assert.ok(home.includes('src="./docs/overview.svg"') && fs.existsSync('overview.svg'))
const cards = [...home.matchAll(/<article>.*?<h3><a href="\.\/docs\/([^"]+)"/g)]
assert.equal(cards.length, 9)
const targetsByName = new Set()
for (const [, link] of cards) {
  const [path, id] = link.split('#')
  assert.match(id, /^topic-/)
  assert.doesNotMatch(path, /^(manual|guides)\//)
  for (const prefix of ['', 'zh/']) {
    const html = fs.readFileSync(prefix + path + (path.endsWith('/') ? 'index.html' : ''), 'utf8')
    assert.ok(html.includes('id="' + id + '"'), prefix + link)
  }
  targetsByName.add(link)
}
assert.equal(targetsByName.size, cards.length)
