// 限独占测试集群。显式指定已由签名机发布的 10 GiB 模板和节点。
// 只用服务 API 创建和删除实例。可选接收字节计数器必须由操作者在目标机独立提供。
import { assert, client, until, save } from '../runtime.mjs'
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { randomUUID } from 'node:crypto'
import { performance } from 'node:perf_hooks'

const env = process.env
assert.match(env.OPENSANDBOX_NAMESPACE || '', /^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_DISTRIBUTION_TEST, 'disposable')
const [mode,node,image,template,rounds] = process.argv.slice(2)
assert.match(image, /^[a-f0-9]{64}$/)
assert.match(node, /^[a-z0-9-]+$/)
const command={cmd:'/bin/sh',args:['-c','test "$(stat -c %s /cold.bin)" = 10737418240 && printf v20-ready']}
const user=await client(), admin=await client('admin')
const control=()=>admin.ui('distribution')
const worker=async()=> (await control()).nodes.find(n=>n.id===node)
const info=async()=> (await worker()).stats.images.find(item=>item.image===image)
const empty=mode==='empty'||mode==='concurrent-empty'
const change=async (action,target=image)=>{
  // 完全冷启动只在独占池执行，确保 Worker 保留与被测镜像不同的引导镜像。
  const body=empty&&action==='clean'?{action}:{action,scope:'public',image:target}
  const {id}=await admin.ui('distribution/nodes/'+node,body)
  return until(async()=>{
    const reply=(await control()).commands.find(c=>c.id===id)
    if(reply?.status==='failed')throw new Error(action+' failed')
    return reply?.status==='succeeded'
  },action,90)
}
const allocated=new Set()
const getRx=()=>env.OPENSANDBOX_RX_COUNTER ? Number(execFileSync(env.OPENSANDBOX_RX_COUNTER,[node],{encoding:'utf8',timeout:5000}).trim()) : null
async function create() {
  const start=performance.now()
  const box=await user.api('/sandboxes',{templateID:template,cpuCount:0.25,memoryMB:128,diskSizeMB:32,timeout:360,firstCommand:command},'POST')
  const elapsed=performance.now()-start
  const {sandboxID:id,firstCommand:result}=box
  allocated.add(id)
  assert.equal(box.imageDigest,image)
  assert.equal(result.exitCode,0)
  assert.equal(Buffer.from(result.stdout,'base64').toString(),'v20-ready')
  return {elapsed:Math.round(elapsed*100)/100,id}
}
const remove=async id=>{await user.remove(id);allocated.delete(id)}
async function run(){
  const initial=await worker()
  assert.ok(initial && initial.mode==='ready')
  if(mode==='prepare'){
    // 先在一台 Worker 挂载已签名的公共版本，使其能作为授权模板发布。
    if(!await info()) await change('preheat')
    const name='v20-'+randomUUID().slice(0,8)
    // 预热指令先于下一次可用镜像心跳完成，短时间内控制面会拒绝未登记摘要。
    const t=await until(async()=>{
      try {return await user.ui('templates',{name,cpuCount:0.25,memoryMB:128,diskSizeMB:32,imageDigest:image})}
      catch (e){if(e.status!==400)throw e}
    },'镜像注册')
    assert.equal(t.status,'ready',t.lastError)
    assert.equal(t.imageDigest,image)
    console.log(t.id)
    return
  }
  assert.ok(!!template)
  const pool=(await admin.ui('pools')).find(p=>p.nodes.some(n=>n.id===node))
  assert.ok(pool.nodes.every(n=>n.id===node||n.limits.active===0||!n.online||n.mode!=='ready'),'请将验收池的调度范围限定为一台 Worker')
  const cold=mode==='cold'||mode==='empty'
  assert.ok(cold || ['concurrent','concurrent-empty','offline','read'].includes(mode))
  if(mode==='concurrent'||mode==='cold'){
    // 仅有大镜像的清单时，清理它也会移除基础包。先让基础镜像自身的签名清单持有引用。
    const base=readFileSync('.cache/image','utf8').trim()
    assert.match(base,/^[a-f0-9]{64}$/)
    await change('preheat',base)
    await until(async()=>{
      const entry=(await worker()).stats.images.find(i=>i.scope==='public' && i.image===base)
      return entry && entry.bytes===entry.cachedBytes
    },'基础包补齐',300)
  }
  const count=Number(rounds|| (cold?10:mode==='concurrent'?100:1))
  assert.ok(Number.isInteger(count)&&count>=1&&count<=200)
  if(mode==='read'||mode==='offline'){
    const {id,elapsed}=await create()
    assert.equal((await admin.ui('sandboxes/'+id)).node,node)
    // 真实读取第 0、127、8191 和最后 1 MiB 的校验标记，防止把零页或稀疏洞当成本地命中。
    const shell='for n in 0 127 8191 10239; do head=$(dd if=/cold.bin bs=1048576 skip=$n count=1 2>/dev/null | head -c 32 | od -An -v -tx1 | tr -d " \\n"); expected=$(printf "opensandbox-cold:%s" "$n" | sha256sum | cut -d" " -f1); test "$head" = "$expected" || exit 1; done'
    const res=await user.ui('sandboxes/'+id+'/tool',{type:'shell',code:shell})
    assert.equal(res.exitCode,0)
    if(mode==='offline') {
      const status=await info()
      assert.ok(status.cachedBytes===status.bytes)
    }
    console.log(JSON.stringify({mode,ms:elapsed,verifiedOffsets:4}))
    return
  }
  const results=[]
  for (let i=0;i<(cold?count:1);i++) {
    // 状态在下一次 Worker 上报后可见，每轮均以明确的清除成功回执为准。
    await change('clean')
    assert.equal(await info(),undefined)
    if(empty)assert.equal((await worker()).stats.images.length,0)
    const before=getRx()
    const started=performance.now()
    const batch=await Promise.allSettled(Array.from({length:cold?1:count},create))
    const elapsed=Math.round(performance.now()-started)
    const after=getRx()
    const errors=batch.filter(t=>t.status==='rejected')
    const boxes=batch.filter(t=>t.status==='fulfilled').map(t=>t.value)
    if(errors.length)console.error('failed:',errors.length,'ok:',boxes.length,errors[0].reason.message)
    assert.equal(errors.length,0)
    assert.equal(new Set(boxes.map(t=>t.id)).size,boxes.length)
    const residents=(await admin.ui('sandboxes?q='+node)).filter(s=>allocated.has(s.sandboxID))
    assert.equal(residents.length,boxes.length)
    const record={ms:elapsed,received:before===null?null:after-before,successful:boxes.length}
    const status=await until(info,'镜像状态',20)
    assert.ok(status.cachedBytes<status.bytes)
    if(!cold) {
      const w=await worker()
      assert.equal(w.stats.images.filter(i=>i.image===image).length,1)
      record.jobs=w.stats.queue
      record.uniquePacks=status.packIds.length
      record.perRequestMs=boxes.map(s=>s.elapsed)
      assert.equal(record.uniquePacks,2)
      assert.equal(record.jobs,empty ? 2 : 1,'每个缺失包应只有一份后台回填任务')
    }
    results.push(record)
    console.log(JSON.stringify({...record,perRequestMs:undefined}))
    for (const b of boxes) await remove(b.id)
  }
  const sorted=results.map(r=>r.ms).sort((a,b)=>a-b)
  const report={mode,results,p50:sorted[Math.ceil(sorted.length*.50)-1],p95:sorted[Math.ceil(sorted.length*.95)-1]}
  save('distribution-'+mode, report)
  if(cold){
    console.log(JSON.stringify({p50:report.p50,p95:report.p95,n:count}))
    assert.ok(report.p50<1000,'P50 未达标')
    assert.ok(results.every(r=>r.received>0 && r.received < 0.05*10*2**30),'需记录目标网卡流量并达到冷启目标')
  }
}
try{await run()}finally{
  for (const id of allocated) await user.remove(id)
  await Promise.all([user.logout(),admin.logout()])
}
