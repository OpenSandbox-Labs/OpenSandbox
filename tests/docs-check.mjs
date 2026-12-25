// Run npm ci --prefix web first. Parse examples without executing user code.
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs'
import { createRequire } from 'node:module'
import { dirname, join, relative, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { spawnSync } from 'node:child_process'

const root = fileURLToPath(new URL('../', import.meta.url))
process.chdir(root)
const requireWeb = createRequire(new URL('../web/package.json', import.meta.url))
const { marked } = requireWeb('marked')
const { parse } = requireWeb('@babel/parser')
const read = path => readFileSync(path, 'utf8')
const errors = []
const files = ['README.md', 'README.zh-CN.md']
const examples = []
for (const folder of ['docs', 'examples', 'portal/manual-source', 'sdk', 'editors/vscode', 'tests/release']) {
  for (const entry of readdirSync(folder, { recursive: true })) {
    if (entry.split('/').includes('node_modules')) continue
    const path = join(folder, entry)
    if (path.endsWith('.md')) files.push(path)
    if (folder === 'examples' && /\.(mjs|py)$/.test(path)) examples.push(path)
  }
}

const anchors = new Map(), links = [], pages = new Map()
let snippets = 0
function syntax(label, lang, source) {
  try {
    if (['js', 'javascript', 'mjs', 'ts', 'typescript'].includes(lang)) {
      parse(source, { sourceType: 'module', plugins: ['ts', 'typescript'].includes(lang) ? ['typescript'] : [] })
    } else if (lang === 'json') JSON.parse(source)
    else if (['sh', 'bash', 'python', 'py'].includes(lang)) {
      const python = ['py', 'python'].includes(lang)
      const result = spawnSync(python ? 'python3' : lang, python
        ? ['-c', 'import ast,sys; ast.parse(sys.stdin.read())'] : ['-n'], { input: source, encoding: 'utf8' })
      if (result.status !== 0) throw result.error || Error(result.stderr)
    } else return
    snippets++
  } catch (error) {
    errors.push(label + ' (' + lang + '): ' + error.message)
  }
}

// 手册的片段链接使用构建器分配的跨页 ID，普通 Markdown 使用标题锚点。
const sections = JSON.parse(read('portal/sections.json'))
const manual = new Set(Object.values(sections).flat())
for (const name of Object.keys(sections)) {
  if (!files.includes('portal/manual-source/' + name + '.md')) errors.push('Missing manual source: ' + name)
}
for (const path of files) {
  const source = read(path)
  const help = path.startsWith('portal/manual-source/')
  const headings = new Set(), structure = [], languages = [], blocks = []
  anchors.set(path, headings)
  if (!source.trim() || !source.endsWith('\n')) errors.push(path + ': empty file or missing final newline')
  for (const [idx, line] of source.split('\n').entries()) {
    if (/\s$/.test(line)) errors.push(path + ':' + (idx + 1) + ': trailing whitespace')
  }
  let cursor = 0
  marked.walkTokens(marked.lexer(source), token => {
    if (token.type === 'heading') {
      structure.push(token.depth)
      const base = token.text.toLowerCase().replace(/<[^>]+>/g, '').replace(/[^\p{L}\p{N}\p{M}_ -]/gu, '').replaceAll(' ', '-')
      let slug = base
      for (let n = 1; headings.has(slug); n++) slug = base + '-' + n
      headings.add(slug)
    }
    if (token.type === 'link' || token.type === 'image') links.push([path, token.href])
    if (token.type === 'html') {
      for (const [, target] of token.raw.matchAll(/\b(?:href|src)=["']([^"']+)["']/gi)) links.push([path, target])
      for (const [, id] of token.raw.matchAll(/\b(?:id|name)=["']([^"']+)["']/gi)) headings.add(id)
    }
    if (token.type !== 'code' || token.codeBlockStyle === 'indented') return
    const lang = (token.lang || '').split(/\s+/)[0].toLowerCase()
    const start = source.indexOf(token.raw.trimEnd(), cursor)
    const between = source.slice(cursor, start)
    if (start >= 0) cursor = start + token.raw.trimEnd().length
    const label = path + ':' + (start < 0 ? 'block ' + (languages.length + 1) : source.slice(0, start).split('\n').length)
    const fence = token.raw.trimStart().match(/^(`{3,}|~{3,})/)?.[1]
    if (!fence || !token.raw.trimEnd().endsWith(fence) || !token.raw.trimEnd().includes('\n'))
      errors.push(label + ': unclosed fence')
    if (!lang) errors.push(label + ': missing fence language')
    languages.push(lang)
    // 教程分步追加到同一文件时，按用户最终运行的完整脚本校验。
    if (lang === 'js' && blocks.at(-1)?.lang === lang && /追加到同一文件|Append this code to the same file/.test(between)) {
      blocks.at(-1).source += '\n' + token.text
    } else blocks.push({ label, lang, source: token.text })
  })
  for (const block of blocks) syntax(block.label, block.lang, block.source)
  if (help) {
    const name = path.split('/').pop().slice(0, -3)
    if (sections[name]?.length !== structure.filter(depth => depth === 2).length)
      errors.push(path + ': manual section IDs differ from page count')
  }
  if (structure[0] !== (help ? 2 : 1)) errors.push(path + ': invalid initial heading')
  if (structure.some((level, i) => i > 0 && level > structure[i - 1] + 1)) errors.push(path + ': skipped heading level')
  pages.set(path, { structure, languages })
}

for (const [path, page] of pages) {
  const help = path.startsWith('portal/manual-source/')
  const translated = help ? path.startsWith('portal/manual-source/en/') : path.endsWith('.zh-CN.md')
  const pair = help
    ? path.replace(/^portal\/manual-source\/(en\/)?/, translated ? 'portal/manual-source/' : 'portal/manual-source/en/')
    : path.replace(/(\.zh-CN)?\.md$/, translated ? '.md' : '.zh-CN.md')
  if (!pages.has(pair)) errors.push(path + ': missing ' + pair)
  else if (!translated) {
    for (const field of ['structure', 'languages']) {
      if (page[field].join() !== pages.get(pair)[field].join()) errors.push(path + ': translation differs in ' + field)
    }
  }
}

for (const [path, href] of links) {
  const page = href.match(/^https:\/\/opensandbox-labs\.github\.io\/OpenSandbox\/docs\/(?:zh\/)?manual\/([^/]+)\.html(?:#.*)?$/)
  if (page && !manual.has(page[1])) errors.push(path + ': unknown manual page ' + href)
  if (/^(?:[a-z][\w+.-]*:|\/\/)/i.test(href)) continue
  try {
    const [target, hash] = href.split('#')
    const file = decodeURIComponent(target.split('?')[0])
    const local = file ? relative(root, resolve(file.startsWith('/') ? '.' : dirname(path), file.replace(/^\//, ''))) : path
    if (local.startsWith('../') || !existsSync(local || '.')) throw Error('missing target')
    if (!hash) continue
    const id = decodeURIComponent(hash)
    const destination = statSync(local || '.').isDirectory() ? join(local, 'README.md') : local
    if (!file && path.startsWith('portal/manual-source/') && manual.has(id)) continue
    if (anchors.get(destination)?.has(id)) continue
    if (/\.html?$/.test(destination) && read(destination).includes('id="' + id + '"')) continue
    if (/^L\d+(-L\d+)?$/.test(id) && +id.split('-').at(-1).slice(1) <= read(destination).split('\n').length) continue
    throw Error('unknown anchor')
  } catch (error) {
    errors.push(path + ': ' + href + ' (' + error.message + ')')
  }
}
for (const path of examples) syntax(path, path.split('.').pop(), read(path))
if (errors.length) {
  console.error(errors.join('\n'))
  process.exitCode = 1
}
console.log(files.length, 'Markdown files,', links.length, 'links,', snippets, 'syntax checks,', errors.length, 'errors')
