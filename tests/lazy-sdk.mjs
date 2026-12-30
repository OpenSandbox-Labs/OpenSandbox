// 在独立 MinIO 栈上用 E2B SDK 验收私有模板按需启动。基础系统已引导，每轮只清空目标机的测试应用视图。
import {execFileSync} from 'node:child_process'
import {createHash,randomBytes} from 'node:crypto'
import {existsSync,mkdirSync,mkdtempSync,readFileSync,rmSync,writeFileSync} from 'node:fs'
import {join,resolve} from 'node:path'
import {Sandbox} from '@e2b/code-interpreter'
import {client,assert,save} from './runtime.mjs'
import {remote} from './lazy-remote.mjs'

const env=process.env
assert.match(env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.match(env.COMPOSE_PROJECT_NAME||'',/^osciregistry[a-f0-9]+$/)
assert.match(env.OPENSANDBOX_ARTIFACT_ENDPOINT||'',/^http:\/\/127\.0\.0\.1:\d+$/)
assert.equal(env.OPENSANDBOX_DISTRIBUTION_MODE,'local')
const run=(cmd,...args)=>execFileSync(cmd,args,{encoding:'utf8',timeout:180000}).trim()
const cli=(...args)=>run('target/debug/opensandbox',...args).split('\n').at(-1)
const [owner,admin]=await Promise.all([client(),client('admin')])
const team=(await owner.ui('me')).team
const name='lazy-'+randomBytes(5).toString('hex'),node=name+'-worker'
const src=env.OPENSANDBOX_NODE||'node-local'
const source=async()=> (await admin.ui('pools')).flatMap(p=>p.nodes).find(n=>n.id===src)
const mode=async mode=>admin.ui('nodes/'+src,{revision:(await source()).revision,mode,reason:'按需镜像首命令验收'},'PATCH')
const tmp=mkdtempSync(resolve('.cache/lazy-sdk-'))
const cleanup=[()=>rmSync(tmp,{recursive:true,force:true}),()=>owner.logout(),()=>admin.logout()]
const rows=[]
let summary
try{
  assert.equal((await source()).mode,'ready')
  const data=randomBytes(24<<20)
  const expected=createHash('sha256').update(data.subarray(0,4096)).digest('hex')
  mkdirSync(join(tmp,'src/app'),{recursive:true})
  writeFileSync(join(tmp,'src/app/cold'),data)
  const layout=join(tmp,'layout')
  const digest=cli('oci-pack',join(tmp,'src'),layout)
  await admin.ui('artifacts',{team,digest,name})
  cleanup.push(()=>admin.ui('artifacts',{team,digest},'DELETE'))
  const {scope,image}=JSON.parse(cli('oci-import',team,digest,layout))
  const manifest=JSON.parse(cli('distribution','verify-packs',scope,image))
  assert.equal(manifest.packs.length,1)
  const [{id,bytes:total}]=manifest.packs
  assert.ok(total>=data.length)
  const template=await owner.ui('templates',{name,cpuCount:0.5,artifactDigest:digest})
  cleanup.push(()=>owner.ui('templates/'+template.id,undefined,'DELETE'))
  assert.equal(template.status,'ready',template.lastError)
  const object='/'+env.OPENSANDBOX_ARTIFACT_BUCKET+'/distribution/v2/'+scope+'/packs/'+id+'.erofs'
  const worker=await remote(admin,node,object)
  cleanup.push(worker.close)
  await mode('paused')
  cleanup.push(()=>mode('ready'))
  const dir=join(worker.cache,'scoped',scope)
  const root=join(dir,'roots',image)
  const n=Number(env.LAZY_ROUNDS||5)
  assert.ok(n>0 && Number.isInteger(n))
  for(let i=0;i<n;i++){
    await worker.reset(scope,image)
    assert.ok(!existsSync(join(dir,'manifests',image+'.json'))&&!existsSync(join(dir,'devices',id)))
    const start=performance.now()
    const box=await Sandbox.create(template.id,{...owner.opts,requestTimeoutMs:120000})
    try{
      const created=performance.now()-start
      const cmd=await box.commands.run('/bin/busybox head -c4096 /app/cold | /bin/busybox sha256sum')
      const first=performance.now()-start,network=worker.bytes()
      assert.equal(cmd.exitCode,0)
      assert.equal(cmd.stdout.split(' ')[0],expected)
      assert.equal((await admin.ui('sandboxes/'+box.sandboxId)).node,node)
      assert.equal(run('findmnt','-n','-M',root,'-O','ro','-o','FSTYPE'),'overlay')
      const dev=run('findmnt','-n','-M',join(dir,'mounts',id),'-t','erofs','-O','ro','-o','MAJ:MIN')
      const bytes=Number(readFileSync('/sys/dev/block/'+dev+'/stat','utf8').trim().split(/\s+/)[2])*512
      assert.ok(existsSync(join(dir,'devices',id,'bitmap'))&&!existsSync(join(dir,'packs',id+'.erofs')))
      assert.ok(bytes>0 && bytes<total && network>0 && network<total,JSON.stringify({bytes,network,total}))
      rows.push({created,first,bytes,total,network})
    }finally{await box.kill()}
  }
  const times=rows.map(r=>r.first).sort((a,b)=>a-b)
  summary={n,p50:times[Math.ceil(.50*n)-1],p99:times[Math.ceil(.99*n)-1],total,
    maxRead:Math.max(...rows.map(r=>r.bytes)),maxNetwork:Math.max(...rows.map(r=>r.network))}
  save('lazy-sdk',{summary,rows})
}finally{
  const errors=[]
  for(const done of cleanup.reverse())try{await done()}catch(e){errors.push(e)}
  if(errors.length)throw new AggregateError(errors,'按需验收资源未完全释放')
}
console.log('PASS E2B 私有签名模板按需读取，首命令内容正确且只回源部分包',JSON.stringify(summary))
