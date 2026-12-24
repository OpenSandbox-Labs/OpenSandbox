// 只在临时 schema 中测试本次新建的独立 Pod。删除使用 API Server 的 UID 前置条件。
import { spawnSync } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { Sandbox } from '@e2b/code-interpreter'
import { assert, client, request, root, until } from './runtime.mjs'

const env=process.env, ns=env.OPENSANDBOX_K8S_NAMESPACE, node=env.OPENSANDBOX_NODE||'node-local'
assert.equal(env.OPENSANDBOX_EXECUTOR,'kubernetes')
assert.equal(root,'http://127.0.0.1:'+env.OPENSANDBOX_PORT)
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(ns||'',/^[a-z0-9][a-z0-9-]{0,62}$/)
assert.match(node,/^[a-zA-Z0-9_-]+$/)
const run=join(env.OPENSANDBOX_STATE,'runs',env.OPENSANDBOX_NAMESPACE)
assert.ok(!existsSync(join(run,'systemd')))
const owner=createHash('sha256').update((env.OPENSANDBOX_K8S_CONTROLLER||'')+env.OPENSANDBOX_NAMESPACE+'/'+node).digest('hex').slice(0,24)
const user=await client(), admin=await client('admin'), before=await user.quota(), marker=randomUUID()
const {sandboxID:sid}=await user.api('/sandboxes',{timeout:900,idleSeconds:600,network:{allowedPorts:[8000]},
  metadata:{interruption:marker}},'POST',{'idempotency-key':marker})
assert.match(sid,/^rl-[a-f0-9]{20}$/)
const dir=join(run,'worker',node,sid), name='opensandbox-'+sid, api='/sandboxes/'+sid
const info=()=>user.ui('sandboxes/'+sid)
const denied=(job,status)=>assert.rejects(job,e=>e.status===status)
function kube(args,input){
  const r=spawnSync(env.OPENSANDBOX_KUBECTL||'kubectl',['-n',ns,'--request-timeout=15s',...args],{input,timeout:20000,encoding:'utf8'})
  assert.equal(r.status,0,'测试 Pod 的 '+args[0]+' 操作失败')
  return r.stdout.trim()
}
function ownPod(generation){
  const pod=JSON.parse(kube(['get','pod',name,'-o','json']))
  const {uid,labels}=pod.metadata
  assert.ok(pod.metadata.namespace===ns&&pod.metadata.name===name&&!pod.metadata.deletionTimestamp)
  assert.ok(labels['opensandbox.io/controller']===owner&&labels['opensandbox.io/session']===sid&&labels['opensandbox.io/generation']===String(generation))
  assert.ok(labels['app.kubernetes.io/name']==='opensandbox-sandbox'&&pod.status.phase==='Running')
  assert.ok(uid&&['active','pod.uid'].every(f=>readFileSync(join(dir,f),'utf8')===uid))
  return uid
}
try {
  const first=await user.api(api)
  assert.equal(first.metadata.interruption,marker)
  const uid=ownPod(first.generation)
  const box=await Sandbox.connect(sid,user.opts)
  const js=async code=>(await box.runCode(code,{language:'javascript'})).text
  assert.equal(await js('let saved=40;saved'),'40')
  // 运行时的临时归档路径被本次标记占用时，runsc 必须拒绝捕获。只移除自己创建的标记。
  const conflict=script=>{
    assert.equal(ownPod(first.generation),uid)
    kube(['exec',name,'-c','runtime','--','/bin/sh','-ec','test "$OPENSANDBOX_POD_SESSION" = "$1"; '+script,
      'opensandbox',sid,marker,'/opensandbox/.state/runs/opensandbox/worker/node-local/'+sid+'/pending'])
  }
  for(const light of [false,true]){
    if(light)await user.api(api+'/pause',{mode:'light'})
    conflict('set -C; printf %s "$2" > "$3"')
    try{
      await denied(user.api(api+'/pause',{}),503)
      const row=await info()
      assert.equal(row.state,'running')
      assert.equal(row.sleepMode,light?'light':undefined)
      assert.ok(!existsSync(join(dir,'captured')))
    }finally{conflict('test "$(cat "$3")" = "$2"; rm -- "$3"; test ! -e "$3"')}
    assert.equal(await js('++saved'),light?'42':'41')
  }
  await user.api(api+'/pause',{})
  const paused=await info()
  assert.equal(paused.state,'paused')
  await admin.ui('sandboxes/'+sid+'/actions',{action:'reconcile',reason:'验证已暂停状态的幂等对账',revision:paused.revision})
  assert.equal((await info()).revision,paused.revision)
  assert.equal(await js('saved'),'42')
  const restored=await info()
  assert.equal(restored.generation,first.generation+1)
  console.log('PASS 捕获失败保持运行或浅休眠，清除冲突后完整暂停恢复原变量，已暂停对账不重复发布')

  const key=await user.ui('sandboxes/'+sid+'/debug-key',{seconds:300})
  const grant=await request(api+'/ports/8000/links',user.login,{})
  assert.ok(key.secret&&grant.token)
  const next=ownPod(restored.generation)
  assert.notEqual(next,uid)
  kube(['delete','--raw','/api/v1/namespaces/'+ns+'/pods/'+name,'-f','-'],
    JSON.stringify({apiVersion:'v1',kind:'DeleteOptions',preconditions:{uid:next}}))
  await until(async()=>(await user.ui('events?q='+sid)).some(e=>e.action==='pod_lost'),'等待 Pod 丢失对账',60)
  assert.equal((await info()).state,'failed')
  await denied(user.api(api+'/connect',{}),409)
  await denied(request('/shared-preview',{'x-opensandbox-share':grant.token}),404)
  assert.ok((await user.ui('incidents?q='+sid)).some(i=>i.reason==='pod_lost'&&i.severity==='critical'))
  assert.equal((await user.ui('events?q='+sid)).filter(e=>e.action==='pod_lost').length,1)
  assert.equal((await user.quota()).active,before.active)
  await user.remove(sid)
  await denied(request('/sandboxes',{'x-api-key':key.secret}),401)
  const [receipt]=(await user.ui('governance?sid='+sid)).receipts
  assert.ok(receipt.completedAt&&!existsSync(dir))
  assert.equal(kube(['get','pod',name,'--ignore-not-found','-o','name']),'')
  const after=await user.quota()
  for(const k of ['sessions','active','cpuCount','memoryMB','diskSizeMB'])assert.equal(after[k],before[k])
  console.log('PASS 同代 Pod 确认丢失后记录损失并停止计算，拒绝唤醒，释放后凭据失效、配额归还')
}finally{
  await user.remove(sid)
  await Promise.all([user.logout(),admin.logout()])
}
