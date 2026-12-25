// 默认只验关闭边界。启用专用构建服务后，要求真实构建、登记和跨租户拒绝全部通过。
import {randomBytes} from 'node:crypto'
import {spawn,execFileSync} from 'node:child_process'
import {assert,client,until} from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
const owner=await client(),other=await client('other')
const path='templates/dockerfile'
const name='online-'+randomBytes(6).toString('hex')
const reject=(fn,status)=>assert.rejects(fn,e=>e.status===status)
let template,builder
try{
  const {base}=await owner.ui(path)
  if(!base){
    assert.notEqual(process.env.OPENSANDBOX_ONLINE_BUILD,'1')
    await reject(()=>owner.ui(path,{name}),409)
    console.log('PASS 默认拒绝在线构建，未运行 BuildKit')
  }else{
    const dockerfile='FROM '+base+'\nCOPY . /app/\nWORKDIR /app\nRUN test -f hello.txt'
    const input={name,dockerfile,files:{'hello.txt':name}}
    for(const files of [{'../bad':'a'},{'/etc/hosts':'b'},{'.dockerignore':'c'}]){
      await reject(()=>owner.ui(path,{...input,files}),400)
    }
    for(const extra of ['FROM scratch','RUN --mount=type=secret,id=key cat /run/secrets/key','ADD https://example.org /x','RUN --network=host true']){
      await reject(()=>owner.ui(path,{...input,dockerfile:dockerfile+'\n'+extra}),400)
    }
    // 验收命名空间动态生成，仅启动本套件自己的独立消费者。
    builder=spawn('./target/debug/opensandbox',['template-builder'],{stdio:'inherit'})
    const {id}=await owner.ui(path,input)
    assert.ok(!(await other.ui(path)).jobs.some(j=>j.id===id))
    const job=await until(async()=>{
      assert.equal(builder.exitCode,null)
      const j=(await owner.ui(path)).jobs.find(j=>j.id===id)
      assert.ok(!('files' in j)&&!('dockerfile' in j))
      assert.notEqual(j.status,'failed')
      return j.status==='ready'&&j
    },'隔离构建和扫描签名',930)
    assert.match(job.imageDigest,/^[a-f0-9]{64}$/)
    const t={name,imageDigest:job.imageDigest,readyCommand:'grep -qx '+name+' /app/hello.txt'}
    await reject(()=>other.ui('templates',t),400)
    template=await owner.ui('templates',t)
    assert.equal(template.status,'ready',template.lastError)
    const instance=await owner.api('/sandboxes',{templateID:template.id,timeout:120})
    try{
      const r=await owner.ui('sandboxes/'+instance.sandboxID+'/tool',{type:'shell',code:'cat /app/hello.txt'})
      assert.equal(r.exitCode,0)
      assert.equal(Buffer.from(r.stdout,'base64').toString(),name)
    }finally{await owner.remove(instance.sandboxID)}
    execFileSync('bash',['tests/template-proof.sh',job.imageDigest],{stdio:'inherit'})
    console.log('PASS 构建、私有镜像授权、跨租户拒绝、内容试跑')
  }
}finally{
  builder?.kill()
  if(template)await owner.ui('templates/'+template.id,undefined,'DELETE')
  await Promise.all([owner.logout(),other.logout()])
}
