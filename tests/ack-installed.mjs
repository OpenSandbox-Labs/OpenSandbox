// 在专属演示工作区原样驱动逐步演示。Kubernetes 只读观察，不手工创建、删除或缩容云节点。
import { execFileSync, spawn } from 'node:child_process'
import { mkdirSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { once } from 'node:events'
import { assert, request, root, save } from './runtime.mjs'

const env=process.env
const mode=process.argv[2]
assert.ok(['--demo','--from-zero','--idle'].includes(mode))
assert.equal(env.OPENSANDBOX_EXECUTOR,'kubernetes')
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
assert.ok(env.OPENSANDBOX_K8S_NODEPOOL&&env.OPENSANDBOX_K8S_NAMESPACE&&env.OPENSANDBOX_REPORT_DIR)
mkdirSync(env.OPENSANDBOX_REPORT_DIR,{mode:0o700})
const start=performance.now(), ms=()=>Math.round(performance.now()-start)
const proof={timeUTC:new Date().toISOString(),mode,steps:[]}
function kube(...args) {
  const raw=execFileSync(env.OPENSANDBOX_KUBECTL,['--request-timeout=12s',...args],
    {encoding:'utf8',stdio:['ignore','pipe','ignore'],timeout:16000,maxBuffer:32<<20})
  return raw
}
const pool=()=>JSON.parse(kube('get','nodes','-l','alibabacloud.com/nodepool-id='+env.OPENSANDBOX_K8S_NODEPOOL,'-o','json')).items
const pods=sid=>JSON.parse(kube('get','pods','-n',env.OPENSANDBOX_K8S_NAMESPACE,'-l',
  'app.kubernetes.io/name=opensandbox-sandbox'+(sid?',opensandbox.io/session='+sid:''),'-o','json')).items
const ready=obj=>obj.status.conditions.some(c=>c.type==='Ready'&&c.status==='True')
async function status(){
  const gateway=await request('/readyz')
  assert.ok(gateway.status==='ready'&&gateway.postgres==='up'&&gateway.redis==='up'&&gateway.workers>0)
  const nodes=pool()
  return {ms:ms(),workers:gateway.workers,nodes:nodes.length,ready:nodes.filter(ready).length,pods:pods().length}
}
const versions=new Set()
async function exercise(){
  // 用伪终端经过官方现场入口，逐次发送回车。原始终端记录仅保存在部署机私有验收目录。
  const child=spawn('script',['-qefc','OPENSANDBOX_STEP=1 ./opensandbox demo',join(env.OPENSANDBOX_REPORT_DIR,'terminal.log')],
    {stdio:['pipe','pipe','pipe'],timeout:390000})
  const done=once(child,'exit')
  let output='',sid,issue
  child.stderr.resume()
  for await(const chunk of child.stdout.setEncoding('utf8')){
    output+=chunk
    if(!output.includes('按回车继续'))continue
    try{
      sid??=output.match(/接入任务\s+(rl-[0-9a-f]{20})/)?.[1]
      assert.ok(sid)
      const matches=pods(sid), nodes=pool(), pod=matches[0]
      if(pod)versions.add(pod.metadata.uid)
      proof.steps.push({ms:ms(),pods:matches.length,nodes:nodes.length,ready:nodes.filter(ready).length,
        running:!!pod&&pod.status.phase==='Running'&&ready(pod),
        inPool:!!pod&&nodes.some(n=>n.metadata.name===pod.spec.nodeName)})
    }catch(e){issue??=e}
    // 采样失败也要让演示走到 finally，归还自己的测试实例。
    output=''
    child.stdin.write('\n')
  }
  const [exit]=await done
  if(issue)throw issue
  assert.equal(exit,0,'请在本机查看演示日志')
  assert.deepEqual(proof.steps.map(s=>s.pods),[1,0,1])
  assert.ok(proof.steps.filter(s=>s.pods).every(s=>s.running&&s.inPool))
  assert.equal(versions.size,2)
  proof.originalPodReplaced=true
  proof.session=JSON.parse(readFileSync(join(env.OPENSANDBOX_REPORT_DIR,'session.json')))
  assert.deepEqual(proof.session.amounts,[48,42])
  assert.equal(proof.session.computedDuringWait,0)
  assert.equal(proof.session.remaining,0)
  assert.equal(pods(sid).length,0)
}
try {
  assert.equal(kube('get','--raw','/readyz').trim(),'ok')
  proof.before=await status()
  assert.equal(proof.before.pods,0,'演示命名空间仍有其他执行实例，请改用空闲窗口')
  if(mode!=='--demo')assert.equal(proof.before.nodes,0,'专属池尚未自然缩到零')
  if(mode!=='--idle')await exercise()
  proof.after=await status()
  assert.equal(proof.after.pods,0)
  if(mode==='--idle')assert.equal(proof.after.nodes,0)
  proof.passed=true
  save('installed',proof)
  console.log('PASS',mode,'专用节点',proof.before.nodes,'→',proof.after.nodes,'执行 Pod',proof.steps.map(s=>s.pods).concat(0).join(' → '))
}catch(e){
  console.error('FAIL',e.code||e.name,'检查阶段',proof.steps.length,'原始记录留在验收目录')
  process.exitCode=1
}
