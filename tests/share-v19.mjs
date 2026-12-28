// bash tests/accept.sh share-v19。只在独立单节点 Linux 验收空间执行。
import { Sandbox } from '@e2b/code-interpreter'
import { execFileSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { assert, client, save, until } from './runtime.mjs'
import { reserveSlots, waitForHealthyNode } from './cost-node.mjs'

const env = process.env
assert.match(env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_EXECUTOR || 'local','local')
const owner = await client(), admin = await client('admin')
const team = (await owner.ui('me')).team
const opts = {...owner.opts, timeoutMs:300000, requestTimeoutMs:120000}
const tmp = mkdtempSync(join(env.OPENSANDBOX_STATE,'runs',env.OPENSANDBOX_NAMESPACE,'sharing-'))
const cli = (...args) => execFileSync('./target/debug/opensandbox',args,{encoding:'utf8'}).trim()
const boxes = [], size = 8*1024*1024, count = 10
const assets = ['app/model-v19.bin','deps/lib-v19.bin']
const report = {assetBytes:size, forks:count, kernel:readFileSync('/proc/sys/kernel/osrelease','utf8').trim(),
  runsc:execFileSync('.cache/runsc',['--version'],{encoding:'utf8'}).split('\n')[0]}
let digest, template
async function run(box, code) {
  const result = await box.runCode(code,{language:'python'})
  assert.equal(result.error, undefined, JSON.stringify(result.error))
  return result.text
}
const read = path => readFileSync(path,'utf8').trim()
function sample(box, asset) {
  const rows = []
  for (const pid of read('/sys/fs/cgroup/'+box.sandboxId+'/cgroup.procs').split('\n')) {
    let smaps
    try { smaps = read('/proc/'+pid+'/smaps') }
    catch (e) { if (e.code==='ENOENT' || e.code==='ESRCH') continue; throw e }
    for(const part of smaps.split(/\n(?=[a-f0-9]+-)/)) {
      const header = part.split('\n',1)[0]
      if (!header.endsWith('/'+asset.split('/')[1])) continue
      const fields = Object.fromEntries([...part.matchAll(/^(\w+):\s+(\d+) kB/gm)].map(m=>[m[1],Number(m[2])]))
      if(fields.Rss!==size/1024 || fields.Anonymous!==0) continue
      rows.push({key:header.split(/\s+/).slice(3,5).join(':'),rss:fields.Rss,pss:fields.Pss,shared:fields.Shared_Clean+fields.Shared_Dirty})
    }
  }
  // systrap 可让多个宿主任务指向相同地址空间，每个实例只选一个完整映射。
  assert.ok(rows.length>0,asset)
  return rows[0]
}
async function create() {
  const box = await Sandbox.create(template.id,opts)
  boxes.push(box)
  return box
}
try {
  await reserveSlots(admin,count+2)
  const {limits} = await owner.ui('quota')
  for (const [metric, per] of Object.entries({active:1,sessions:1,memoryMB:256,diskSizeMB:64,cpuCount:0.25})) {
    const target = (count+2)*per
    if (limits[metric] >= target) continue
    const approval = await owner.ui('applications',{metric,target,reason:'共享页实测'})
    await admin.ui('applications/'+approval.id,{status:'approved',review:'隔离验收'})
  }
  for (const dir of ['app','deps']) mkdirSync(join(tmp,'src',dir),{recursive:true})
  assets.forEach((asset,i)=>writeFileSync(join(tmp,'src',asset),Buffer.alloc(size,41+i)))
  const layout = join(tmp,'layout')
  const hash = cli('oci-pack',join(tmp,'src'),layout)
  await admin.ui('artifacts',{name:'sharing-test',team,digest:hash})
  digest = hash
  cli('oci-import',team,digest,layout)
  await waitForHealthyNode(admin)
  template = await owner.ui('templates',{name:'sharing-test',artifactDigest:digest,cpuCount:0.25,memoryMB:256,diskSizeMB:64})
  assert.equal(template.status,'ready',template.lastError)
  const init = `from opensandbox_memory import open_asset
import os
assert os.path.isfile("/.opensandbox-asset-cache-v1")
a=open_asset('/${assets[0]}')
b=open_asset('/${assets[1]}')
heap=bytearray(b'Z')
`
  const touch = 'sum(a[::4096])+sum(b[::4096])'
  const expected = String(83*size/4096)
  const src = await create(), other = await create()
  for(const box of [src,other]) assert.equal(await run(box,init+touch),expected)
  const children = await Sandbox.fork(src.sandboxId,{...opts,count})
  for(const child of children) if (!(child instanceof Error)) boxes.push(child)
  assert.equal(boxes.length,count+2)
  for(const box of boxes) assert.equal(await run(box,touch),expected)
  for(const asset of assets) {
    const rows = boxes.map(box=>sample(box,asset))
    assert.equal(new Set(rows.map(r=>r.key)).size,1)
    const pssKiB = rows.map(r=>r.pss), rssKiB = rows.map(r=>r.rss)
    const total = xs=>xs.reduce((a,b)=>a+b,0)
    const savings = 1-total(pssKiB)/total(rssKiB)
    assert.ok(rows.every(r=>r.shared===size/1024 && r.pss>0))
    assert.ok(savings>=0.90,JSON.stringify({asset,savings}))
    report[asset]={pssKiB,rssKiB,savings}
  }
  // 交叉检查节点采样链路。它包含库映射，口径比这里的两个文件宽。
  await until(async()=>{
    const [node]=(await admin.ui('pools')).flatMap(p=>p.nodes)
    report.nodeSharedBytes=node.sharedBytes
    return node.sharedBytes>=boxes.length*size*2*0.9
  },'节点共享页收益',30)
  const denied = await other.runCode('a[0]=1',{language:'python'})
  assert.equal(denied.error?.name,'TypeError')
  assert.equal(await run(children[0],`patch=open_asset('/${assets[0]}', copy_on_write=True,length=4096)
patch[0]=89
heap[0]=88
(patch[0],heap[0],a[0])`),'(89, 88, 41)')
  for(const box of boxes.filter(b=>b!==children[0])) assert.equal(await run(box,'(a[0],b[0],heap[0])'),'(41, 42, 90)')
  assert.equal(await children[0].pause(),true)
  boxes[2] = await Sandbox.connect(children[0].sandboxId,opts)
  assert.equal(await run(boxes[2],'(patch[0],heap[0],a[0],b[0])'),'(89, 88, 41, 42)')
  assert.equal(await run(boxes[2],touch),expected)
  assert.equal(await run(src,touch),expected)
  for(const asset of assets) {
    const mapped=sample(boxes[2],asset)
    assert.equal(mapped.key,sample(src,asset).key)
    assert.equal(mapped.shared,size/1024)
  }
} finally {
  for(const box of boxes.reverse()) await owner.remove(box.sandboxId)
  await until(async()=> (await owner.quota()).active === 0,'回收实例')
  if(template) await owner.ui('templates/'+template.id,undefined,'DELETE')
  if(digest) await admin.ui('artifacts',{team,digest},'DELETE')
  rmSync(tmp,{recursive:true,force:true})
  await Promise.all([owner.logout(),admin.logout()])
}
save('share-v19',report)
console.log('PASS share-v19', report)
