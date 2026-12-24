// 使用安装目录内的 SDK 和演示账号。只释放本次创建的沙箱，不调整缓存和节点池。
import { Sandbox } from '@e2b/code-interpreter'
import { client, assert } from './runtime.mjs'
import { execFileSync } from 'node:child_process'
const ns = process.env.OPENSANDBOX_K8S_NAMESPACE
assert.equal(process.env.OPENSANDBOX_EXECUTOR, 'kubernetes')
const get = (...args) => JSON.parse(execFileSync(process.env.OPENSANDBOX_KUBECTL,
  ['get', ...args, '-n', ns, '-o', 'json', '--request-timeout=12s'], {maxBuffer: 16*1024*1024}))
const c = await client()
let box
try {
  const started = new Date().toISOString()
  const t = performance.now()
  const elapsed = () => Math.round(performance.now()-t)
  box = await Sandbox.create('base', {...c.opts,timeoutMs:180000})
  const createMs = elapsed()
  let outputMs
  const r = await box.commands.run('printf opensandbox-locality', {onStdout: s => { if(s) outputMs ??= elapsed() }})
  const doneMs = elapsed()
  assert.equal(r.stdout,'opensandbox-locality')
  assert.ok(outputMs !== undefined, '未收到 SDK stdout 回调')
  console.log(JSON.stringify({started, createMs, outputMs, doneMs}))
  // 并发创建时不能拿其他应用或沙箱的事件作为本次证据。
  const pods = get('pods','-l','opensandbox.io/session='+box.sandboxId).items
  assert.equal(pods.length,1)
  const p = pods[0]
  const node = get('node',p.spec.nodeName)
  const events = get('events','--field-selector','involvedObject.uid='+p.metadata.uid).items
  // 调度器和 kubelet 时钟可能有偏差，保留原始时间，客户端耗时单独用单调钟。
  const preferred = p.spec.affinity?.podAffinity?.preferredDuringSchedulingIgnoredDuringExecution
  const image = p.spec.containers[0].image
  const labels = {'app.kubernetes.io/name':'opensandbox-image-cache','opensandbox.io/cache-digest':image.split('@sha256:')[1].slice(0,32)}
  const selector = Object.entries(labels).map(([k,v])=>k+'='+v).join(',')
  const cache = get('pods','-l',selector,'--field-selector','spec.nodeName='+p.spec.nodeName).items.find(item=>
    item.metadata.ownerReferences?.some(o=>o.kind==='DaemonSet' && o.name==='opensandbox-image-cache') &&
    item.spec.containers.some(c=>c.image===image) && item.status.conditions?.some(c=>c.type==='Ready' && c.status==='True'))
  console.log(JSON.stringify({node:p.spec.nodeName, nodeCreated:node.metadata.creationTimestamp,
    preferred, cacheReady:!!cache,
    created:p.metadata.creationTimestamp, conditions:p.status.conditions.map(c=>[c.type,c.lastTransitionTime]),
    images:p.spec.containers.map(c=>[c.image,c.imagePullPolicy,node.status.images?.some(i=>i.names.includes(c.image)) ?? null]),
    events:events.map(e=>[e.eventTime||e.firstTimestamp,e.reason,e.reason==='Pulled'?e.message:undefined]).sort()}))
  if(process.argv.includes('--require-cache')) {
    assert.ok(cache,'同节点没有对应摘要的就绪缓存 Pod')
    assert.ok(preferred?.some(({weight,podAffinityTerm:t})=>weight>0 && t.topologyKey==='kubernetes.io/hostname' &&
      Object.entries(labels).every(([k,v])=>t.labelSelector.matchLabels[k]===v)), '缺少同摘要软亲和')
    assert.equal(p.spec.containers[0].imagePullPolicy,'IfNotPresent')
    assert.ok(events.some(e=>e.reason==='Pulled' && e.message.includes(image) && e.message.includes('already present')), '未观测到镜像命中')
  }
} finally {
  try { if(box) await box.kill() } finally { await c.logout() }
}
