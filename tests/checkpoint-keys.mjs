// 真实 gVisor 捕获、离线换密和原镜像恢复。脚本只接受验收目录，输出不包含客户数据和测试凭据。
import { createCipheriv,createDecipheriv,createHash,createHmac,randomBytes } from 'node:crypto'
import { chmodSync,cpSync,existsSync,mkdirSync,readdirSync,readFileSync,renameSync,statSync,writeFileSync } from 'node:fs'
import { basename,dirname,join } from 'node:path'
import { spawnSync } from 'node:child_process'
import { Sandbox } from '@e2b/code-interpreter'
import { assert,client,root } from './runtime.mjs'

const {OPENSANDBOX_STATE:state,OPENSANDBOX_NAMESPACE:ns,OPENSANDBOX_NODE:node}=process.env
assert.match(state,/^\/tmp\/opensandbox-ck\.[a-zA-Z0-9]{8}\/state$/)
assert.match(ns,/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(node,'node-local')
assert.equal(root,'http://127.0.0.1:22180')
const base=dirname(state)
const run=join(state,'runs',ns)
const dir=join(run,'worker',node)
const ringPath=join(run,'checkpoint-keys',node+'.json')
const sessionPath=join(state,'session.key')
const json=path=>JSON.parse(readFileSync(path,'utf8'))
const ring=()=>json(ringPath)
const manifest=path=>json(join(path,'manifest'))
const first=ring()
const session=readFileSync(sessionPath,'utf8').trim()
const firstId=first.active
const marker='ck-'+randomBytes(30).toString('hex')
const forbidden=[session,marker,first.keys[firstId]]
const digest=content=>createHash('sha256').update(content).digest('hex')
function redacted(output){
  for(const field of forbidden)assert.ok(!output.includes(field),'管理员输出或服务日志包含敏感字段')
}
function processCall(argv,denied){
  const r=spawnSync('./opensandbox',argv,{encoding:'utf8',timeout:90000})
  const output=r.stdout+r.stderr
  redacted(output)
  if(denied){
    assert.ok(r.status>0&&denied.test(output),'应拒绝 '+argv[0]+' '+(argv[1]||''))
  }else assert.ok(r.status===0,'未能完成 '+argv[0]+' '+(argv[1]||''))
  return r.stdout
}
const cmd=(...args)=>JSON.parse(processCall(['checkpoint-keys',...args]))
const deny=(expected,...args)=>processCall(['checkpoint-keys',...args],expected)
const write=(path,v)=>writeFileSync(path,v,{mode:0o600})
function without(path,fn){
  const saved=join(base,basename(path)+'.saved')
  renameSync(path,saved)
  try {fn();assert.ok(!existsSync(path),'不能隐式重建丢失的密钥')} finally {renameSync(saved,path)}
}
function replace(path,v,fn){
  const saved=readFileSync(path)
  write(path,v)
  try {fn()}finally{write(path,saved)}
}

// 与新实现独立地生成上一版的真实 v3 制品。内存和工作盘均来自本次 runsc 捕获。
function legacy(path){
  const m=manifest(path)
  for(const part of ['work','memory']){
    const file=join(path,part+'.enc')
    const input=readFileSync(file)
    const salt=randomBytes(16)
    const derive=(secret,version,value)=>createHmac('sha256',secret).update('opensandbox/checkpoint/v'+version).update(value).digest()
    const old=derive(first.keys[m.keyID],4,input.subarray(0,16))
    const next=derive(session,3,salt)
    const aad=Buffer.from([m.sid,m.generation,m.image,part].join(':'))
    const chunks=[salt]
    for(let offset=16,i=0;offset<input.length;offset+=1048592,i++){
      const nonce=Buffer.alloc(12)
      nonce.writeBigUInt64LE(BigInt(i))
      const open=createDecipheriv('aes-256-gcm',old,nonce)
      open.setAAD(aad).setAuthTag(input.subarray(offset,offset+16))
      const data=Buffer.concat([open.update(input.subarray(offset+16,offset+1048592)),open.final()])
      const seal=createCipheriv('aes-256-gcm',next,nonce)
      seal.setAAD(aad)
      const body=Buffer.concat([seal.update(data),seal.final()])
      chunks.push(seal.getAuthTag(),body)
    }
    write(file,Buffer.concat(chunks))
  }
  m.format=3
  delete m.keyID
  write(join(path,'manifest'),JSON.stringify(m))
}

const u=await client(), outsider=await client('other')
const box=await Sandbox.create({...u.opts,idleSeconds:600,timeoutMs:600000})
const sid=box.sandboxId
const paused=join(dir,sid,'snapshot')
const js=async(b,code)=>(await b.runCode(code,{language:'javascript'})).text
const named=async memory=>u.api('/sandboxes/'+sid+'/snapshots',{memory})
const pathOf=p=>join(dir,'snapshots',p.id)
const checkFile=async b=>assert.ok((await b.files.read('/home/user/proof.txt'))===marker)
const checkClone=async p=>{
  const b=await Sandbox.create(p.id,u.opts)
  try {
    await checkFile(b)
    assert.equal(await js(b,'typeof retained==="undefined"?0:++retained'),p.memory?'42':'0')
  }finally{await b.kill()}
}
await box.files.write('/home/user/proof.txt',marker)
assert.equal(await js(box,'let retained=41;retained'),'41')
assert.equal(await box.pause(),true)
const full=await named(true),disk=await named(false),prior=await named(true)
assert.equal(statSync(ringPath).mode&0o777,0o600)
assert.ok(ring().keys[firstId]!==session)
for(const path of [paused,pathOf(full),pathOf(disk),pathOf(prior)]){
  const m=manifest(path)
  assert.ok(m.format===4&&m.keyID===firstId)
  for(const part of m.memory?['work','memory']:['work']){
    const bytes=readFileSync(join(path,part+'.enc'))
    assert.ok(!bytes.includes(marker))
    forbidden.push(bytes.subarray(32,64).toString('hex'),bytes.subarray(0,30).toString('base64'))
  }
}
deny(/执行节点正在运行/,'rotate')
await assert.rejects(outsider.api('/snapshots/'+full.id),e=>e.status===404)
processCall(['worker-down'])
legacy(pathOf(prior))
const before=cmd('verify')
assert.equal(before.legacyV3,1)
assert.equal(before.keys[firstId],3)
assert.equal(before.verified,4)
without(sessionPath,()=>deny(/旧检查点依赖/,'verify'))
console.log('PASS 真实 gVisor 工作盘、内存与只盘快照，兼容原 session.key 密文，拒绝在线轮换与跨工作区读取')

without(ringPath,()=>{
  deny(/检查点密钥缺失/,'verify')
  deny(/检查点密钥缺失/,'rotate')
  processCall(['worker-up'],/worker 启动失败/)
})
chmodSync(ringPath,0o644)
try {deny(/检查点密钥缺失/,'verify')} finally {chmodSync(ringPath,0o600)}
const broken=ring()
broken.keys[firstId]=randomBytes(32).toString('hex')
forbidden.push(broken.keys[firstId])
replace(ringPath,JSON.stringify(broken),()=>deny(/检查点密钥缺失/,'verify'))
const rotated=cmd('rotate')
const newId=rotated.active
forbidden.push(ring().keys[newId])
assert.notEqual(newId,firstId)
assert.equal(rotated.keys[firstId],3)
assert.equal(rotated.keys[newId],0)
deny(/仍有检查点依赖/,'retire',firstId)
deny(/不能撤销当前/,'retire',newId)
assert.ok(readFileSync(sessionPath,'utf8').trim()===session)
console.log('PASS 密钥误删、内容替换或权限放宽都拒绝使用，原密钥恢复后轮换，依赖未清前禁止撤销')

processCall(['worker-up'])
await checkClone(full)
await checkClone(prior)
const fresh=await named(false)
assert.equal(manifest(pathOf(fresh)).keyID,newId)
assert.equal(manifest(paused).keyID,firstId)
processCall(['worker-down'])
const verify=cmd('verify')
assert.equal(verify.keys[newId],1)
assert.equal(verify.keys[firstId],3)
const corrupt=join(pathOf(full),'memory.enc')
const oldDigest=digest(readFileSync(join(paused,'work.enc')))
replace(corrupt,readFileSync(corrupt).subarray(0,1234),()=>deny(/快照校验失败/,'migrate'))
assert.equal(digest(readFileSync(join(paused,'work.enc'))),oldDigest)
const migrated=cmd('migrate')
assert.equal(migrated.migrated,4)
assert.equal(migrated.legacyV3,0)
assert.equal(migrated.keys[firstId],0)
assert.equal(migrated.keys[newId],5)
assert.notEqual(digest(readFileSync(join(paused,'work.enc'))),oldDigest)
assert.equal(cmd('migrate').migrated,0)
assert.equal(cmd('retire',firstId).keys[firstId],undefined)
assert.ok(!Object.hasOwn(ring().keys,firstId))
replace(ringPath,JSON.stringify(first),()=>deny(/检查点密钥缺失/,'verify'))
without(sessionPath,()=>assert.equal(cmd('verify').keys[newId],5))
console.log('PASS 新旧密钥并存可恢复，旧制品另存使用新密钥，密文损坏阻断迁移，重试幂等，撤销后仅新密钥可验')

const oldNode=join(base,'previous-node')
renameSync(dir,oldNode)
mkdirSync(join(dir,sid),{recursive:true,mode:0o700})
for(const p of ['identity','snapshots',sid+'/snapshot'])cpSync(join(oldNode,p),join(dir,p),{recursive:true})
without(ringPath,()=>deny(/检查点密钥缺失/,'verify'))
assert.equal(cmd('verify').verified,5)
processCall(['worker-up'])
for(const p of [prior,full,disk,fresh]){
  await checkClone(p)
  if(p===full){
    await u.ui('snapshots/'+p.id,undefined,'DELETE')
    const audit=await u.ui('audit?q='+p.id)
    assert.ok(audit.some(r=>r.action==='snapshot.delete'&&r.target===p.id))
  }else await u.api('/snapshots/'+p.id,undefined,'DELETE')
  assert.ok(!existsSync(pathOf(p)))
}
const restored=await Sandbox.connect(sid,u.opts)
await checkFile(restored)
assert.equal(await js(restored,'++retained'),'42')
await restored.kill()
assert.ok(!existsSync(join(dir,sid)))
const events=await u.ui('events?q='+sid)
assert.ok(events.some(r=>r.action==='delete'&&r.state==='deleted'&&r.sid===sid))
redacted(JSON.stringify(events))
await u.logout()
await outsider.logout()
processCall(['worker-down'])
assert.equal(cmd('verify').verified,0)
for(const log of readdirSync(run).filter(name=>name.endsWith('.log')))redacted(readFileSync(join(run,log),'utf8'))
console.log('PASS 独立节点目录与密钥恢复，回读原工作盘和变量，核对删除事件、审计与实际目录，日志脱敏')
