// 同一台 Worker 上实测模板文件的物理页分摊；不记录地址、文件内容或宿主 PID。
import { Sandbox } from '@e2b/code-interpreter'
import { execFileSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { assert, client, save, until } from './runtime.mjs'
import { reserveSlots } from './cost-node.mjs'

const env = process.env
assert.match(env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_EXECUTOR || 'local','local')
const owner = await client(), admin = await client('admin')
const team = (await owner.ui('me')).team
const opts = {...owner.opts, timeoutMs:300000, requestTimeoutMs:120000}
const tmp = mkdtempSync(join(env.OPENSANDBOX_STATE,'runs',env.OPENSANDBOX_NAMESPACE,'sharing-'))
const cli = (...args) => execFileSync('./target/debug/opensandbox',args,{encoding:'utf8'}).trim()
const boxes = [], size = 16*1024*1024
const count = Number(env.SHARING_FORKS || 2)
assert.ok(Number.isInteger(count) && count >= 2 && count <= 10)
const report = {assetBytes:size, forks:count, kernel:readFileSync('/proc/sys/kernel/osrelease','utf8').trim(),
  runsc:execFileSync('.cache/runsc',['--version'],{encoding:'utf8'}).split('\n')[0]}
let digest, template
async function run(box, code) {
  const result = await box.runCode(code,{language:'python'})
  assert.equal(result.error, undefined, JSON.stringify(result.error))
  return result.text
}
const read = path => readFileSync(path,'utf8').trim()
const group = box => '/sys/fs/cgroup/'+box.sandboxId+'/'
function sample(box, modified=false) {
  const rows = []
  for (const pid of read(group(box)+'cgroup.procs').split('\n')) {
    let smaps
    try { smaps = read('/proc/'+pid+'/smaps') }
    catch (e) { if (e.code==='ENOENT' || e.code==='ESRCH') continue; throw e }
    for(const part of smaps.split(/\n(?=[a-f0-9]+-)/)) {
      const header = part.split('\n',1)[0]
      if (!header.endsWith('/sharing.bin')) continue
      const fields = Object.fromEntries([...part.matchAll(/^(\w+):\s+(\d+) kB/gm)].map(m=>[m[1],Number(m[2])]))
      rows.push({key:header.split(/\s+/).slice(3,5).join(':'),rss:fields.Rss,pss:fields.Pss,shared:fields.Shared_Clean+fields.Shared_Dirty})
    }
  }
  // systrap 的多个宿主任务可能指向相同地址空间。样本只有一份完整映射，按实例取一次。
  const mapping = rows.find(r=>r.rss===size/1024 || (modified && r.rss>=size/1024-2048))
  assert.ok(mapping,JSON.stringify(rows))
  return mapping
}
async function create() {
  const box = await Sandbox.create(template.id,opts)
  boxes.push(box)
  return box
}
const touch = 'sum(data[::4096])'
const expected = String(41*size/4096)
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
  writeFileSync(join(tmp,'src/app/check'),'ok')
  writeFileSync(join(tmp,'src/deps/sharing.bin'),Buffer.alloc(size,41))
  const layout = join(tmp,'layout')
  const hash = cli('oci-pack',join(tmp,'src'),layout)
  await admin.ui('artifacts',{name:'sharing-test',team,digest:hash})
  digest = hash
  cli('oci-import',team,digest,layout)
  template = await owner.ui('templates',{name:'sharing-test',artifactDigest:digest,cpuCount:0.25,memoryMB:256,diskSizeMB:64})
  assert.equal(template.status,'ready',template.lastError)
  const init = "from opensandbox_memory import open_asset\npath='/deps/sharing.bin'\n"
  const src = await create()
  assert.equal(await run(src,init+"data=open_asset(path,copy_on_write=True)\n"+touch),expected)
  const other = await create()
  assert.equal(await run(other,init+"data=open_asset(path)\n"+touch),expected)
  const denied = await other.runCode('data[0]=1',{language:'python'})
  assert.equal(denied.error?.name,'TypeError')
  const outside = await other.runCode("open_asset('/usr/bin/node')",{language:'python'})
  assert.equal(outside.error?.name,'ValueError')
  const children = await Sandbox.fork(src.sandboxId,{...opts,count})
  for(const child of children) if (!(child instanceof Error)) boxes.push(child)
  assert.equal(boxes.length,count+2)
  for(const box of boxes) assert.equal(await run(box,touch),expected)
  const rows = boxes.map(box=>sample(box))
  assert.equal(new Set(rows.map(r=>r.key)).size,1)
  report.rssKiB = rows.map(r=>r.rss)
  report.pssKiB = rows.map(r=>r.pss)
  report.sharedKiB = rows.map(r=>r.shared)
  assert.ok(rows.every(r=>r.shared===size/1024))
  assert.ok(report.pssKiB.reduce((a,b)=>a+b,0)<=size/1024)
  assert.equal(await run(children[0],'data[0]=97\ndata[0]'),'97')
  for(const box of [src,other,...children.slice(1)]) assert.equal(await run(box,'data[0]'),'41')
  assert.equal(await run(children[0],"open(path,'rb').read(1)[0]"),'41')
  assert.equal(await children[0].pause(),true)
  const resumed = await Sandbox.connect(children[0].sandboxId,opts)
  assert.equal(await run(resumed,'data[0]'),'97')
  assert.equal(await run(src,'data[0]'),'41')
  assert.equal(await run(resumed,'data[4096]'),'41')
  boxes[2] = resumed
  // 写后恢复必须仍能映射未触碰的文件页，不应为一个字节复制整个文件。
  assert.equal(await run(resumed,touch),String(Number(expected)+56))
  // smaps 的 Shared 取决于采样当下有多少进程驻留同一页。暂停期间旧映射已撤销，
  // 恢复后也要重新读满独立的只读参照组，避免拿已回收的页表做比较。
  assert.equal(await run(other,touch),expected)
  report.remainingSharedKiB = sample(resumed,true).shared
  assert.ok(report.remainingSharedKiB >= size/1024 - 2048)
  // 保留完整只读视图，另开一页私有窗口；只修改这个窗口，原视图保持原值。
  const window = children[1]
  assert.equal(await run(window,"import mmap\npage=mmap.PAGESIZE\npatch=open_asset(path,copy_on_write=True,offset=page,length=page)\npatch[0]=76\n(patch[0],data[page],len(patch)==page)"),'(76, 41, True)')
  assert.equal(await window.pause(),true)
  boxes[3] = await Sandbox.connect(window.sandboxId,opts)
  assert.equal(await run(boxes[3],'(patch[0], data[page])'),'(76, 41)')
  assert.equal(await run(boxes[3],touch),expected)
  assert.equal(await run(other,touch),expected)
  const windowMap = sample(boxes[3])
  assert.equal(windowMap.key,rows[0].key)
  report.windowSharedKiB = windowMap.shared
  assert.equal(report.windowSharedKiB,size/1024)
  // 同一组实例已读热页缓存，再各读取一份到 Python 堆；统计增量，不混入启动成本。
  const memory = () => boxes.map(b=>Number(read(group(b)+'memory.current')))
  const before = memory()
  for(const box of boxes) {
    assert.equal(await run(box,"heap=open(path,'rb').read()\nsum(heap[::4096])"),expected)
  }
  report.heapExtraBytes = memory().map((n,i)=>n-before[i])
} finally {
  for(const box of boxes.reverse()) await owner.remove(box.sandboxId)
  await until(async()=> (await owner.quota()).active === 0,'回收实例')
  if(template) await owner.ui('templates/'+template.id,undefined,'DELETE')
  if(digest) await admin.ui('artifacts',{team,digest},'DELETE')
  rmSync(tmp,{recursive:true,force:true})
  await Promise.all([owner.logout(),admin.logout()])
}
save('sharing',report)
console.log('PASS sharing', report)
