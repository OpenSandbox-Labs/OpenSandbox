// 从完成的验收目录打包可公开复核的数据。只处理列出的结构化样本，不拷贝日志、截图、端点或配置。
import assert from 'node:assert/strict'
import {readFileSync, writeFileSync, mkdirSync} from 'node:fs'
import {join} from 'node:path'
import {createHash} from 'node:crypto'

const [source, out] = process.argv.slice(2)
assert.ok(source && out, 'node tests/ack-evidence.mjs <全量 ACK 批次目录> <新目录>')
const read = name => readFileSync(join(source, name), 'utf8')
const lines = read('summary').trim().split('\n')
const pass = lines.filter(v => /^PASS /.test(v))
const n = lines.at(-1).match(/^全量 · 总计 (\d+) 组 · 未通过 0 组 · \d+ s$/)
assert.ok(n && pass.length === Number(n[1]) && pass.length === lines.length-2, '缺少全量通过记录')
assert.equal(new Set(pass.map(s=>s.split(' ')[1])).size, pass.length)
const files = ['ack-first-use','session','ack-idle','ack-recovery','ack-live','ack-fairness',
  'ack-revoke','ack-governance','ack-sources','ack-cycles','ack-scheduling','ack-oci',
  'ack-scale','builds','creation','lifetime','subtasks','billing-release']
const names = new Map()
function masked(kind, value) {
  if (!names.has(kind)) names.set(kind, new Map())
  const known = names.get(kind)
  if (!known.has(value)) known.set(value, kind+'-'+(known.size+1))
  return known.get(value)
}
function sanitize(v, k='') {
  if (Array.isArray(v)) return v.map(x=>sanitize(x,k))
  if (v && typeof v==='object') {
    // 扩缩容事件中，创建时间以真实节点 UID 为键。和访问信息使用同一份映射。
    return Object.fromEntries(Object.entries(v).map(([key,x])=>[
      k==='nodeCreated'?masked('node',key):key,sanitize(x,key)
    ]))
  }
  if (typeof v!=='string') return v
  // 用一一映射保留前后同一性，避免把真实节点、请求或实例标识带入交付目录。
  if (/^(node|nodeUID|uids)$/.test(k)) return masked('node',v)
  if (/^(uid|pod)$/.test(k)) return masked('pod',v)
  if (/^(account|sid|requestID|container)$/.test(k)) return masked(k,v)
  if (/^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(v)) return masked('resource',v)
  return v
}
const index = {run:lines[0], count:pass.length, samples:{}}
const rendered = new Map()
for (const name of files) {
  const raw=read(name+'.json'), receipt=JSON.parse(raw)
  if(name==='billing-release') assert.ok(receipt.status===204&&receipt.splitTail&&receipt.attempts===1&&receipt.phase==='done')
  if(name==='ack-scale') assert.equal(receipt.ok,true)
  if(name==='ack-live') assert.ok(receipt.passed)
  if(name==='ack-fairness') assert.equal(receipt.success,true)
  const safe=JSON.stringify(sanitize(receipt),null,2)+'\n'
  // 密钥、网络地址或意外身份出现时停止归档，避免静默抹去有业务意义的错误。
  if (/\b[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}\b|(?:https?|containerd|postgres(?:ql)?|redis):\/\/|\b(?:\d{1,3}\.){3}\d{1,3}\b|[\w.+-]+@[\w.-]+\.|rl-[a-f0-9]{20}\b|"(?:(?:api|private)[_-]?key|token|password|secret|authorization|cookie)"\s*:\s*"[^"]+"/i.test(safe)) throw Error('待人工核对 '+name)
  rendered.set(name+'.json',safe)
  index.samples[name]=createHash('sha256').update(safe).digest('hex')
}
// 只摘取固定格式的 SDK 计数和原始断言结果，不输出示例参数、响应或异常正文。
const sdk=read('sdk.log'), mounted=read('hotmount.log')
function number(re) {
  const match=sdk.match(re)
  assert.ok(match,'SDK 计数不存在')
  return Number(match[1])
}
const details={
  sdkChecks:number(/^通过 (\d+) 项检查。/m),
  observedMethodsAndRoutes:number(/^PASS SDK 真实请求 · (\d+) 条方法与路由/m),
  unsupportedDenied:/^PASS SDK 拒绝未支持的网络策略/m.test(sdk),
  cleanInstall:/^PASS 文档示例 · 空目录安装/m.test(sdk),
  retainedHandle:/^PASS 卷停用拒绝越权和旧版本，.*第 4 字节继续/m.test(mounted)
}
assert.ok(Object.values(details).every(Boolean),'SDK 或卷停用缺少成功记录')
index.contract=details
mkdirSync(out,{mode:0o700})
for(const [name,safe] of rendered) writeFileSync(join(out,name),safe)
writeFileSync(join(out,'index.json'),JSON.stringify(index,null,2)+'\n')
console.log('PASS',pass.length,'组同时通过，导出',rendered.size,'份数据')
