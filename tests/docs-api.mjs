// Run from any directory. No server, packages or credentials required.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { spawnSync } from 'node:child_process'

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8')
const spec = JSON.parse(read('docs/reference/openapi.json'))
assert.equal(spec.openapi, '3.1.0')
const rust = read('src/e2b.rs').split('async fn fork(')[0]
const source = new Set()
// 展开 Rust 路由里的方法与路径备选项。文件传输和进程流由独立分发器处理。
const alternatives = text => [...text.matchAll(/"([^"]+)"/g)].map(m => m[1])
for (const [, methods, segments] of rust.matchAll(/\(\s*((?:"[A-Z]+"\s*\|?\s*)+),\s*\[([^\]]+)\]\s*,?\s*\)/g)) {
  if (segments.includes('"process.Process"')) continue
  let paths = ['']
  for (const part of segments.split(',').map(s => s.trim()).filter(Boolean)) {
    const values = alternatives(part)
    if (!values.length) values.push('{' + ({ sid: 'sandboxID', op: 'operationID' }[part] ?? part) + '}')
    paths = paths.flatMap(path => values.map(v => path + '/' + v))
  }
  for (const method of alternatives(methods)) for (const path of paths) source.add(method + ' ' + path)
}
assert(source.has('POST /sandboxes/{sandboxID}/pause'))
const operations = new Map(), ids = new Set()
for (const [path, methods] of Object.entries(spec.paths)) {
  for (const [method, op] of Object.entries(methods)) {
    const name = method.toUpperCase() + ' ' + path
    operations.set(name, op)
    assert(op.operationId && !ids.has(op.operationId), name)
    ids.add(op.operationId)
    const params = op.parameters.filter(p => p.in === 'path')
    assert.deepEqual(params.map(p => p.name), [...path.matchAll(/\{(\w+)\}/g)].map(m => m[1]), name)
    assert(params.every(p => p.required), name)
    assert(op.responses.default && Object.keys(op.responses).some(k => /^2\d\d$/.test(k)), name)
    for (const group of op.security ?? spec.security)
      for (const scheme of Object.keys(group)) assert(spec.components.securitySchemes[scheme], scheme)
  }
}
assert.deepEqual(new Set(operations.keys()), source)
for (const [, ref] of JSON.stringify(spec).matchAll(/"\$ref":"#\/([^"]+)"/g))
  assert(ref.split('/').reduce((obj, k) => obj?.[k], spec), ref)
const auth = read('src/auth.rs')
for (const { name } of Object.values(spec.components.securitySchemes))
  assert(auth.includes('"' + name.toLowerCase() + '"'), name)
// 对照处理器读取的参数，避免两份文档同步写错后仍然通过。
const handlers = ['e2b', 'launch', 'observe', 'gateway', 'catalog', 'hotmount', 'storage', 'model', 'lifecycle', 'resize'].map(m => read('src/' + m + '.rs')).join('\n')
for (const op of operations.values()) {
  for (const p of op.parameters.filter(p => p.in !== 'path'))
    assert(handlers.includes('"' + (p.in === 'header' ? p.name.toLowerCase() : p.name) + '"'), p.name)
  const body = op.requestBody?.content['application/json'].schema.$ref.split('/').pop()
  if (body) for (const field of Object.keys(spec.components.schemas[body].properties))
    assert(handlers.includes('"' + field + '"'), body + '.' + field)
}
for (const suffix of ['', '.zh-CN']) {
  const doc = read('docs/reference/rest' + suffix + '.md')
  const seen = new Set()
  for (const [, name, args, codes] of doc.matchAll(/^\| `([A-Z]+ \/[^`]+)` \| [^|]+ \| ([^|]+) \| ([\d/]+) \|$/gm)) {
    const op = operations.get(name)
    assert(op && !seen.has(name), name)
    seen.add(name)
    const body = op.requestBody?.content['application/json'].schema.$ref.split('/').pop()
    const inputs = op.parameters.filter(p => p.in !== 'path').map(p => p.name)
    if (body) inputs.push(...Object.keys(spec.components.schemas[body].properties))
    assert.equal(args, inputs.join(', ') || '—', name)
    assert.equal(codes, Object.keys(op.responses).filter(k => k.startsWith('2')).join('/'), name)
  }
  assert.deepEqual(seen, source)
  const example = doc.match(/```bash\n([\s\S]*?)```/)[1]
  assert.equal(spawnSync('bash', ['-n'], { input: example }).status, 0)
  for (const [, reason] of doc.matchAll(/^\| \d{3} \| ([a-z_, ]+) \|/gm))
    for (const value of reason.split(', ')) assert(read('src/model.rs').includes('"' + value + '"'), value)
}
console.log('API reference verified:', operations.size, 'operations,', Object.keys(spec.paths).length, 'paths,', Object.keys(spec.components.schemas).length, 'schemas')
