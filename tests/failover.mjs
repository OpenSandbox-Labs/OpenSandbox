// 仅在 fleet.sh 创建的独立测试空间内暂停进程。SIGSTOP 保留数据库锁，SIGKILL 才真正释放任期。
import {assert,client,testReplica,until} from './runtime.mjs'
import {readFileSync,realpathSync,existsSync} from 'node:fs'
import {spawnSync} from 'node:child_process'
const env=process.env, ns=env.OPENSANDBOX_NAMESPACE
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(env.OPENSANDBOX_NODE,'fleet-a')
const bin=realpathSync('target/debug/opensandbox')
const dir=env.OPENSANDBOX_STATE+'/runs/'+ns
const text=f=>readFileSync(f,'utf8')
const tenant=await client(), other=await client('other'), admin=await client('admin'), replica=await testReplica()
const {sandboxID:sid}=await tenant.api('/sandboxes',{idleSeconds:180,timeout:300})
const path='/sandboxes/'+sid
const shell=code=>tenant.ui('sandboxes/'+sid+'/tool',{type:'shell',code})
const owner=async()=>(await admin.ui('sandboxes/'+sid)).node
assert.equal(await owner(),'fleet-a')
assert.equal((await shell('echo persisted > proof')).exitCode,0)
await tenant.api(path+'/pause',{})
assert.equal((await tenant.quota()).active,0)
const boot=()=>assert.equal(spawnSync(bin,['worker-up'],{env:{...env,OPENSANDBOX_NODE:'fleet-b',OPENSANDBOX_WORKER_PORT:env.OPENSANDBOX_FLEET_PORT},timeout:60000}).status,0)
boot()
const [pid,tick]=text(dir+'/worker-fleet-a.pid').trim().split(' ')
assert.match(pid,/^[1-9]\d+$/)
const proc='/proc/'+pid
function signal(name){
  assert.equal(text(proc+'/stat').split(') ').at(-1).split(' ')[19],tick)
  assert.equal(realpathSync(proc+'/exe'),bin)
  assert.equal(text(proc+'/cmdline').split('\0')[1],'worker')
  const vars=text(proc+'/environ').split('\0')
  for(const v of ['OPENSANDBOX_NAMESPACE='+ns,'OPENSANDBOX_NODE=fleet-a'])assert.ok(vars.includes(v))
  process.kill(Number(pid),name)
}
signal('SIGSTOP')
try{
  await until(async()=> (await admin.ui('pools')).flatMap(p=>p.nodes).find(n=>n.id==='fleet-a').online===false,'心跳过期',25)
  await assert.rejects(tenant.api(path+'/connect',{}),e=>e.status===503)
  assert.equal((await tenant.quota()).active,0)
}finally{signal('SIGKILL')}
await until(()=>!existsSync(proc+'/exe'),'旧任期退出')
await assert.rejects(other.api(path+'/connect',{}),e=>e.status===404)
const response=await fetch(replica+path+'/connect',{method:'POST',headers:{...tenant.login,'content-type':'application/json'},body:'{}',signal:AbortSignal.timeout(60000)})
assert.ok(response.ok,'接管 HTTP '+response.status)
await response.arrayBuffer()
assert.equal(await owner(),'fleet-b')
assert.equal((await shell('grep -qx persisted proof')).exitCode,0)
assert.equal((await tenant.quota()).active,1)
assert.equal(spawnSync(bin,['worker-up'],{timeout:60000}).status,0)
assert.equal(await owner(),'fleet-b')
await tenant.remove(sid)
assert.equal((await tenant.quota()).active,0)
await Promise.all([tenant.logout(),other.logout(),admin.logout()])
console.log('PASS 旧任期持锁拒绝接管，跨工作区拒绝恢复，第二 API 经共享检查点恢复到新 Worker，原节点重启不夺回，配额归零')
