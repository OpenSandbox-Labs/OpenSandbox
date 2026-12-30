import { languages } from './languages.mjs'
import { manualGroups, sections } from './sidebar.mjs'
import { renderMermaidSVG } from 'beautiful-mermaid'
import fs from 'node:fs'
import path from 'node:path'

const read = (file) => fs.readFileSync('../' + file, 'utf8')
const repo = 'https://github.com/OpenSandbox-Labs/OpenSandbox'
// 双语原文按二级标题拆页，稳定的 ID 也用于解析旧手册的片段链接。
const files = JSON.parse(read('portal/sections.json'))
const manualRoot = 'portal/manual-source/'
// 保留旧版页面目录复制出的链接。固定的 topic-* 链接仍用于侧栏和切换语言。
const previousFragments = {
  'lazy#layers': ['reuse-oci-layers-across-versions', '跨版本复用-oci-层'],
  'lazy#prefetch': ['worker-caches-and-read-ahead', 'worker-缓存与预读'],
}
const sources = fs
  .readdirSync('../docs', { recursive: true })
  .filter((f) => f.endsWith('.md'))
  .map((f) => 'docs/' + f)
for (const folder of ['sdk', 'examples']) {
  for (const name of fs.readdirSync('../' + folder, { recursive: true })) {
    if (
      name.split('/').length <= 2 &&
      !name.includes('node_modules') &&
      /^README(\.zh-CN)?\.md$/.test(path.basename(name))
    )
      sources.push(folder + '/' + name)
  }
}
const routes = new Map()
for (const file of sources.sort()) {
  const prefix = file.endsWith('.zh-CN.md') ? '/zh/' : '/'
  let slug = file
    .replace(/^docs\//, '')
    .replace(/(\.zh-CN)?\.md$/, '')
    .replace(/\bREADME$/, 'index')
  if (
    slug === 'index' &&
    file.includes('README') &&
    sources.includes(file.replace('README', 'index'))
  )
    slug = 'overview'
  routes.set(file, prefix + slug + '.md')
}

fs.rmSync('generated', { recursive: true, force: true })
fs.mkdirSync('generated/public', { recursive: true })
fs.copyFileSync('../web/opensandbox.svg', 'generated/public/logo.svg')
fs.copyFileSync(
  '../docs/reference/openapi.json',
  'generated/public/openapi.json',
)
const navigation = {}
for (const zh of [false, true]) {
  const prefix = zh ? '/zh/' : '/'
  const pages = new Map()
  const manual = {}
  function save(file, route, markdown) {
    if (pages.has(route)) throw Error('Duplicate route ' + route)
    const title = markdown.match(/^# (.+)$/m)?.[1] || route
    pages.set(route, {
      text: title,
      link: route.replace(/index\.md$/, '').replace(/\.md$/, '.html'),
    })
    // 保留代码块内的 Markdown 示例及 shell 语法，只转换正文链接。
    // 从 SDK 表格复用可运行命令，避免示例与原文版本不同步。
    if (file.startsWith('sdk/README')) {
      const examples = [
        ...markdown.matchAll(
          /^\| \[(Python|TypeScript|Go|Rust)\].*?\| [^`]*`([^`]+)`/gm,
        ),
      ]
      if (examples.length > 1) {
        const tabs = examples
          .map(([, lang, cmd]) => '```bash [' + lang + ']\n' + cmd + '\n```')
          .join('\n\n')
        markdown = markdown.replace(
          /(^\| \[Rust\].*$)/m,
          '$1\n\n::: code-group\n' + tabs + '\n:::',
        )
      }
    }
    let diagram = 0
    let body = markdown
      .split(/(^```[^]*?^```\s*$)/gm)
      .map((part, i) => {
        if (i % 2) {
          if (!part.startsWith('```mermaid')) return part
          // 构建时渲染图表，读者离线也能查看和复制原图代码。
          const image =
            '/diagram-' +
            route.slice(1, -3).replaceAll('/', '-') +
            '-' +
            ++diagram +
            '.svg'
          fs.writeFileSync(
            'generated/public' + image,
            renderMermaidSVG(part.slice(10).trim().slice(0, -3)),
          )
          return (
            '![' +
            title +
            '](' +
            image +
            ')\n\n::: details ' +
            (zh ? '查看图表源码' : 'Diagram source') +
            '\n' +
            part +
            '\n:::\n'
          )
        }
        return part
          .replace(
            /^\[.*?\]\(.*?\) · .*?\[(English|简体中文)\]\(.*?\)\s*$/gm,
            '',
          )
          .replace(/^\[(English|简体中文)\]\(.*?\)\s*$/gm, '')
          .replace(/\]\(([^)\s]+)\)/g, (all, url) => {
            const website =
              'https://opensandbox-labs.github.io/OpenSandbox/docs/'
            if (url.startsWith(website))
              return '](/' + url.slice(website.length) + ')'
            if (/^(?:\w+:|\/)/.test(url)) return all
            if (url.startsWith('#'))
              return file.startsWith(manualRoot) && manual[url.slice(1)]
                ? '](' + prefix + 'manual/' + url.slice(1) + '.md)'
                : all
            const [relative, hash] = url.split('#')
            const target = path.join(path.dirname(file), relative)
            if (target.startsWith('docs/diagrams/') && target.endsWith('.svg')) {
              const asset = '/' + path.basename(target)
              fs.copyFileSync('../' + target, 'generated/public' + asset)
              return '](' + asset + ')'
            }
            let link =
              target === 'docs/reference/openapi.json'
                ? '/openapi.json'
                : routes.get(target)
            if (/^(?:docs\/)?manual\/[^/]+\.md$/.test(target))
              link =
                prefix +
                path.basename(path.dirname(target)) +
                '/' +
                path.basename(target).replace('.zh-CN.md', '.md')
            if (/manual(?:\.en)?\.html$/.test(target))
              return (
                '](' +
                prefix +
                'manual/' +
                (hash?.split('/')[0] || 'prepare') +
                '.md)'
              )
            if (!link) {
              if (!fs.existsSync('../' + target))
                throw Error(file + ' missing ' + target)
              link =
                repo +
                '/' +
                (fs.statSync('../' + target).isDirectory() ? 'tree' : 'blob') +
                '/main/' +
                target
            }
            return '](' + link + (hash ? '#' + hash : '') + ')'
          })
      })
      .join('')
      .replace(/^!\[([^\]]+)\]\((\/[\w.-]+\.svg)\)$/gm, '[![$1]($2)]($2)')
    fs.mkdirSync('generated' + path.dirname(route), { recursive: true })
    // 全文复制保留所有 SDK 标签内的源代码，去掉阅读器语法，链接在站外也可打开。
    if (route.startsWith(prefix + 'manual/')) {
      const copy = body.replace(/^::: *(?:code-group)? *\n/gm, '')
        .replace(/^(```\w+) \[[^\n]*\]$/gm, '$1')
        .replace(/(\]\()\/(?!\/)/g, '$1https://opensandbox-labs.github.io/OpenSandbox/docs/')
      fs.mkdirSync('generated/public/markdown' + path.dirname(route), { recursive: true })
      fs.writeFileSync('generated/public/markdown' + route + '.txt', copy)
    }
    // 目录保留普通 Markdown 链接，筛选控件仅在网页上显示。
    if (route === prefix + 'manual/index.md' || route === prefix + 'configuration/index.md') {
      const filter = route.endsWith('/manual/index.md') ? '<DirectoryFilter manual />' : '<DirectoryFilter />'
      body = body.replace(/^## /m, filter + '\n\n## ')
    } else if (route.startsWith(prefix + 'manual/')) {
      // 折叠可选管理接口，保留章节锚点和上方完整的可复制示例。
      const label = zh ? '查看调用示例' : 'Show request example'
      body = body.split(/(?=^## )/m).map(section => {
        const [heading, ...content] = section.split('\n')
        if (!/^## (使用 OpenSandbox 管理 API（可选）|Us(e|ing) the OpenSandbox management API \(optional\))$/.test(heading))
          return section
        return [heading, '', '<details>', '<summary>' + label + '</summary>', '',
          content.join('\n').trim(), '', '</details>', '', ''].join('\n')
      }).join('')
    }
    const meta = '---\nsource: ' + JSON.stringify(file) + '\n'
    fs.writeFileSync(
      'generated' + route,
      meta + (body.startsWith('---\n') ? body.slice(4) : '---\n' + body),
    )
  }
  for (const [name, ids] of Object.entries(files)) {
    const file = manualRoot + (zh ? '' : 'en/') + name + '.md'
    const parts = read(file).trim().split(/^## /m).slice(1)
    if (parts.length !== ids.length) throw Error(file)
    ids.forEach((id, i) => {
      if (manual[id]) throw Error('Duplicate manual ID ' + id)
      manual[id] = { file, body: '# ' + parts[i].replace(/^### /gm, '## ') }
    })
  }
  for (const [id, { file, body }] of Object.entries(manual))
    save(file, prefix + 'manual/' + id + '.md', languages(id, body, zh, read))
  // Pages 不为目录自动列出文章，两个语言入口都需要生成独立的首页。
  const guide = [zh ? '# 用户手册' : '# User guide']
  for (const [en, cn, ids] of manualGroups) {
    // 切换语言时沿用同一个目录锚点。
    guide.push('## ' + (zh ? cn : en) + ' {#' + en.toLowerCase().replaceAll(' ', '-') + '}')
    const links = ids.split(' ').map(id => {
      const { text, link } = pages.get(prefix + 'manual/' + id + '.md')
      return '- [' + text + '](' + link + ')'
    })
    guide.push(links.join('\n'))
  }
  save('portal/sidebar.mjs', prefix + 'manual/index.md', guide.join('\n\n') + '\n')
  for (const [file, route] of routes)
    if (route.startsWith('/zh/') === zh) save(file, route, read(file))
  navigation[prefix] = sections.map(([english, chinese, items], index) => ({
    text: zh ? chinese : english,
    collapsed: index > 1,
    items: items.map(([en, cn, route, enHeading, cnHeading]) => {
      const [slug, anchor] = route.split('#')
      const key = prefix + slug + '.md'
      const page = pages.get(key)
      if (!page) throw Error('Missing sidebar page ' + key)
      let link = page.link
      if (anchor) {
        // 在原标题前插入固定锚点，保留原有标题链接，同时让语言切换沿用相同片段。
        const heading = '## ' + (zh ? cnHeading : enHeading) + '\n'
        const file = 'generated' + key
        const body = fs.readFileSync(file, 'utf8')
        if (body.split(heading).length !== 2)
          throw Error(key + ' missing unique ' + heading)
        const id = 'topic-' + anchor
        const anchors = [id, previousFragments[route]?.[zh ? 1 : 0]]
          .filter(Boolean)
          .map((name) => '<span class="topic-anchor" id="' + name + '"></span>')
          .join('')
        fs.writeFileSync(file, body.replace(heading, anchors + '\n\n' + heading))
        link += '#' + id
      }
      return { text: zh ? cn : en, link }
    }),
  }))
  console.log(prefix, pages.size, 'pages')
}
fs.writeFileSync('.vitepress/navigation.json', JSON.stringify(navigation))
