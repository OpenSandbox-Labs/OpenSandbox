// 只向当前目录对应的回环服务发出演示凭据。端口复用时先确认 Rust 实例标记。
import { readFileSync, mkdirSync, writeFileSync } from 'node:fs'
import { setTimeout as sleep } from 'node:timers/promises'
import assert from 'node:assert/strict'
import { performance } from 'node:perf_hooks'
export { assert, sleep }
export const root = process.env.OPENSANDBOX_URL || 'http://127.0.0.1:18789'
const state = process.env.OPENSANDBOX_STATE || '.state'
const namespace = process.env.OPENSANDBOX_NAMESPACE || 'opensandbox'
// 实例目录仍保存 runsc 和检查点。工作盘与本地卷只在对应节点的 XFS 项目目录下取证。
export const xfsNode = (node=process.env.OPENSANDBOX_NODE || 'node-local',base=process.env.OPENSANDBOX_XFS_ROOT || state+'/xfs') =>
  base+'/'+namespace+'/'+node
export const workPath = (sid,node,base) => xfsNode(node,base)+'/work/'+sid
assert.match(namespace,/^opensandbox(_test_[a-f0-9]+)?$/)
assert.match(root,/^http:\/\/127\.0\.0\.1:\d+$/)
const port = new URL(root).port
const instance = readFileSync(state+'/runs/'+namespace+'/api-'+port+'.instance','utf8').trim()
export async function testReplica(){
  assert.match(namespace,/^opensandbox_test_[a-f0-9]{12}$/)
  const other=process.env.OPENSANDBOX_SECOND_PORT
  assert.match(other,/^[1-5][0-9]{4}$/)
  const origin='http://127.0.0.1:'+other
  const mark=readFileSync(state+'/runs/'+namespace+'/api-'+other+'.instance','utf8').trim()
  const ready=await (await fetch(origin+'/readyz',{redirect:'error',signal:AbortSignal.timeout(8000)})).json()
  assert.ok(mark&&ready.instance===mark,'副本身份不一致')
  return origin
}
export async function timed(fn) {
  const start = performance.now()
  const value = await fn()
  return [value,Math.round(performance.now()-start)]
}
export async function until(fn, label, seconds=20) {
  const end=performance.now()+seconds*1000
  do {
    const v=await fn()
    if(v) return v
    await sleep(160)
  } while(performance.now()<end)
  throw new Error(label+' 超时')
}
export function save(name, result) {
  const path=process.env.OPENSANDBOX_REPORT_DIR||'.cache'
  mkdirSync(path,{recursive:true})
  writeFileSync(path+'/'+name+'.json',JSON.stringify(result,null,2)+'\n',{mode:0o600})
}
export async function request(path, headers={}, body, method=body===undefined?'GET':'POST', allowed=[]) {
  const r=await fetch(root+path,{
    method,headers:{'content-type':'application/json',...headers},
    redirect:'error',signal:AbortSignal.timeout(60000),
    body:body===undefined?undefined:JSON.stringify(body)
  })
  const raw=await r.text()
  if(!r.ok&&!allowed.includes(r.status)){
    const msg=new Error(method+' '+path.split('?')[0]+' 返回 HTTP '+r.status)
    msg.status=r.status
    throw msg
  }
  return raw?JSON.parse(raw):null
}
export async function client(role='demo'){
  assert.ok(['demo','other','admin','viewer'].includes(role))
  const ready=await request('/readyz')
  assert.ok(instance && ready.instance===instance,'服务身份不一致')
  const admin=['admin','viewer'].includes(role)
  const apiKey=readFileSync(state+'/'+(admin?'admin':role)+'.key','utf8').trim()
  const headers=admin?{'x-admin-key':apiKey}:{'x-api-key':apiKey}
  const {ticket}=await request(admin?'/admin/tickets':'/ops/tickets',headers,admin?{role}:{})
  const {session}=await request('/ops/login',{'x-opensandbox-ticket':ticket},{})
  const login={'x-opensandbox-session':session}
  const api=(path,body,method,extra={},allowed=[])=>request(path,{...headers,...extra},body,method,allowed)
  const ui=(path,body,method)=>request((admin?'/admin/api/':'/console/')+path,login,body,method)
  return {
    api,ui,login,
    opts:admin?undefined:{apiKey,apiUrl:root,sandboxUrl:root,requestTimeoutMs:30000},
    quota:async()=>(await ui('quota')).usage,
    remove:async sid=>api('/sandboxes/'+sid,undefined,'DELETE',{},[404]),
    logout:async()=>request('/ops/login',login,undefined,'DELETE')
  }
}
