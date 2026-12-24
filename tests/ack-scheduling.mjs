// 使用真实调度器、kubelet 和 gVisor，区分调度等待、镜像错误、慢就绪和真正可执行。
import assert from 'node:assert/strict'
import {execFileSync} from 'node:child_process'
import {randomUUID} from 'node:crypto'
import {Sandbox} from '@e2b/code-interpreter'
import {client,root,save,until,sleep} from './runtime.mjs'
const env=process.env
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_EXECUTOR,'kubernetes')
assert.equal(env.OPENSANDBOX_KUBECTL,process.cwd()+'/tests/ack-admission.sh')
const a=await client(),b=await client('other')
const start=performance.now(),ms=()=>Math.round(performance.now()-start)
const report={timeUTC:new Date().toISOString(),cases:{},ok:false}
const tracked=[]
const list=sid=>{
  assert.match(sid,/^rl-[0-9a-f]{20}$/)
  const path='/api/v1/namespaces/'+env.OPENSANDBOX_K8S_NAMESPACE+'/pods?labelSelector='+encodeURIComponent('opensandbox.io/session='+sid)
  const result=JSON.parse(execFileSync(env.OPENSANDBOX_TEST_KUBECTL,['--request-timeout=10s','get','--raw',path],
    {timeout:14000,stdio:['ignore','pipe','ignore']})).items
  assert.ok(result.length<=1)
  return result[0]
}
async function balance(){
  const pick=({sessions,active,cpuCount,memoryMB,diskSizeMB})=>[sessions,active,cpuCount,memoryMB,diskSizeMB]
  return Promise.all([a,b].map(async u=>pick(await u.quota())))
}
const before=await balance()
async function submit(user,name,cpuCount){
  const key=randomUUID()
  const base={cpuCount,timeout:900,idleSeconds:700,metadata:{fixture:name}}
  const op=await user.api('/sandboxes',base,'POST',{prefer:'respond-async','idempotency-key':key})
  const sid=op.sandboxID
  const task={sid,user,key,base,operation:()=>user.api('/operations/'+op.operationID),proof:{cpuCount,acceptedMs:ms()}}
  tracked.push(task)
  report.cases[name]=task.proof
  assert.equal(op.status,'pending')
  return task
}
function observed(task,pod){
  const spec=pod.spec.containers[0]
  assert.equal(pod.metadata.name,'opensandbox-'+task.sid)
  assert.equal(spec.resources.requests.cpu,task.proof.cpuCount*1000+'m')
  assert.equal(spec.resources.limits.cpu,spec.resources.requests.cpu)
  task.proof.automount=pod.spec.automountServiceAccountToken
  assert.equal(task.proof.automount,false)
}
async function negative(task,kind){
  const seen=await until(async()=>{
    const p=list(task.sid)
    if(!p)return false
    const scheduling=p.status.conditions?.find(c=>c.type==='PodScheduled')
    const reason=kind==='capacity'?scheduling?.reason:p.status.containerStatuses?.[0].state?.waiting?.reason
    return (kind==='capacity'?reason==='Unschedulable':reason==='InvalidImageName')?{p,reason}:false
  },'确认失败原因',100)
  observed(task,seen.p)
  task.proof.reason=seen.reason
  assert.equal((await task.operation()).status,'pending')
  const failed=await until(async()=>{
    const result=await task.operation()
    assert.ok(['failed','pending'].includes(result.status))
    if(result.status==='pending'){ await sleep(1300);return false }
    return result
  },'启动失败应在期限内闭合',190)
  task.proof.failedMs=ms()
  assert.equal(failed.status,'failed')
  assert.ok(task.proof.failedMs-task.proof.acceptedMs<198000)
  await until(()=>!list(task.sid),'回收失败的 Pod',30)
  task.proof.podRemoved=true
}
async function slow(task){
  const running=await until(()=>{
    const p=list(task.sid)
    return p?.status.phase==='Running'&&p.status.containerStatuses?.[0].ready===false&&p
  },'Running 但未就绪',120)
  observed(task,running)
  task.proof.waitingMs=ms()
  assert.ok(running.spec.nodeName)
  assert.equal((await task.operation()).status,'pending')
  // E2B 详情只展示可连接的实例。异步创建在此期间由 operation 返回 pending。
  await assert.rejects(task.user.api('/sandboxes/'+task.sid), {status:409})
  task.proof.detailBeforeReady=409
  await until(async()=> (await task.operation()).status==='succeeded','达到就绪条件',95)
  task.proof.readyMs=ms()
  assert.ok(list(task.sid)?.status.containerStatuses[0].ready)
  const box=await Sandbox.connect(task.sid,{...task.user.opts,timeoutMs:900000})
  assert.equal((await box.commands.run('printf 42')).stdout,'42')
  task.proof.firstOutputMs=ms()
  return box
}
try{
  const delayed=await submit(a,'slow',.75)
  const capacity=await submit(b,'capacity',1.25)
  const image=await submit(b,'image',1.5)
  const responses=await Promise.allSettled([slow(delayed),negative(capacity,'capacity'),negative(image,'image')])
  const error=responses.find(r=>r.status==='rejected')
  if(error)throw error.reason
  const original=responses[0].value
  const rejected=await fetch(root+'/sandboxes',{method:'POST',headers:{'content-type':'application/json',
    'x-api-key':a.opts.apiKey},redirect:'error',body:JSON.stringify({kvm:true})})
  assert.equal(rejected.status,400)
  assert.equal((await rejected.json()).metric,'kvm')
  assert.equal((await original.commands.run('printf retained')).stdout,'retained')
  const fresh=await submit(a,'ordinary',1)
  await until(async()=> (await fresh.operation()).status==='succeeded','恢复正常落点',160)
  const next=await Sandbox.connect(fresh.sid,a.opts)
  assert.equal((await next.commands.run('printf recovered')).stdout,'recovered')
  fresh.proof.firstOutputMs=ms()
  report.ok=true
} catch (e){
  report.error={kind:e.name,status:e.status,line:e.stack?.match(/ack-scheduling\.mjs:(\d+)/)?.[1]}
  console.error('FAIL 调度闭环',report.error)
} finally {
  for(const {user,sid} of tracked){
    await user.remove(sid)
    await until(()=>!list(sid),'执行 Pod 删除',40)
  }
  await until(async()=>JSON.stringify(await balance())===JSON.stringify(before),'配额归还',30)
  report.reclaimed=true
  await Promise.all([a.logout(),b.logout()])
  report.totalMs=ms()
  save('ack-scheduling',report)
}
if(!report.ok)process.exitCode=1
else console.log('PASS 不可调度、错误镜像、慢就绪、拒绝未知后端及正常恢复，原实例可用、无残留',report.totalMs,'ms')
