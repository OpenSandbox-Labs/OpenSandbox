// 真实 CLI 和 OCI 构建工具。回环对象存储只模拟 HTTP，逐次核对实际上传、读取和拒绝的对象。
import assert from 'node:assert/strict'
import {execFile,execFileSync} from 'node:child_process'
import {randomBytes,createHash} from 'node:crypto'
import {mkdirSync,readFileSync,writeFileSync,statSync,rmSync,existsSync,cpSync} from 'node:fs'
import {createServer} from 'node:http'
import {join,resolve} from 'node:path'
import {promisify} from 'node:util'

const bin=resolve('target/debug/opensandbox'),cleanup=resolve('tests/worker-clean.sh')
const tmp=execFileSync('mktemp',['-d',resolve('.cache/empty-worker.XXXXXXXX')],{encoding:'utf8'}).trim()
const publisher=join(tmp,'publisher'),layout=join(tmp,'layout'),data=join(tmp,'data')
const worker=join(tmp,'.state'),cache=join(worker,'distribution'),dir=join(cache,'scoped/public')
const objects=new Map(),events=[]
const sha=body=>createHash('sha256').update(body).digest('hex')
const server=createServer(async(req,res)=>{
  const key=req.url
  events.push([req.method,key])
  if(req.method==='PUT'){
    const parts=[]
    for await(const part of req)parts.push(part)
    const body=Buffer.concat(parts)
    assert.equal(req.headers['x-amz-content-sha256'],sha(body))
    objects.set(key,body)
    return res.end()
  }
  const body=objects.get(key)
  if(!body)return res.writeHead(404).end()
  if(req.method==='HEAD')return res.end()
  assert.equal(req.method,'GET')
  if(!req.headers.range)return res.end(body)
  const [,start,end]=/^bytes=(\d+)-(\d+)$/.exec(req.headers.range).map(Number)
  res.writeHead(206,{'content-range':'bytes '+start+'-'+end+'/'+body.length})
  res.end(body.subarray(start,end+1))
})
const env={...process.env,RUST_LOG:'off',OPENSANDBOX_NAMESPACE:'opensandbox_test_'+randomBytes(6).toString('hex'),
  OPENSANDBOX_STATE:worker,OPENSANDBOX_DISTRIBUTION_DIR:cache,OPENSANDBOX_DISTRIBUTION_MODE:'local',
  OPENSANDBOX_ARTIFACT_BUCKET:'opensandbox',OPENSANDBOX_REMOTE_WORKER:'1',
  OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY:join(worker,'distribution.pub')}
delete env.OPENSANDBOX_CONFIG_DIR
delete env.OPENSANDBOX_DISTRIBUTION_SIGNING_KEY
const secret=join(publisher,'distribution.key')
const umoci=(...args)=>execFileSync('umoci',args)
const json=path=>JSON.parse(readFileSync(path))
const keys=op=>events.filter(([method])=>method===op).map(([,key])=>key)
const base='/opensandbox/distribution/v2/public/'
const index=id=>base+'manifests/'+id+'.json'
const pack=p=>'packs/'+p.id+'.erofs'
const bad=p=>assert.rejects(p,e=>e.code===1)
async function cli(op,id,options={}){
  events.length=0
  const {stdout}=await promisify(execFile)(bin,['distribution',op,'public',id],{
    cwd:options.cwd||tmp,env:{...env,...options.env},timeout:120000})
  return op==='mount'?stdout.trim():JSON.parse(stdout.trim().split('\n').at(-1))
}
const migrate=id=>cli('migrate',id,{cwd:publisher,env:{OPENSANDBOX_REMOTE_WORKER:'0',
  OPENSANDBOX_DISTRIBUTION_SIGNING_KEY:secret,OPENSANDBOX_DISTRIBUTION_DIR:join(publisher,'distribution')}})
const verify=id=>cli('verify-packs',id,{env:{OPENSANDBOX_ARTIFACT_ENDPOINT:undefined}})
function version(value,label){
  if(label)umoci('config','--image',layout+':runtime','--config.label','revision='+label)
  else{
    writeFileSync(join(data,'version'),value)
    execFileSync('tar',['-C',data,'-cf',join(tmp,'layer.tar'),...(value==='v1'?['large','version']:['version'])])
    umoci('raw','add-layer','--image',layout+':runtime',join(tmp,'layer.tar'))
  }
  return json(join(layout,'index.json')).manifests[0].digest.slice(7)
}
try{
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve))
  env.OPENSANDBOX_ARTIFACT_ENDPOINT='http://127.0.0.1:'+server.address().port
  for(const path of [publisher,worker,data])mkdirSync(path,{mode:0o700})
  for(const key of ['artifact-access','artifact-secret'])writeFileSync(join(worker,key),randomBytes(16).toString('hex'))
  execFileSync('openssl',['genpkey','-algorithm','ED25519','-out',secret])
  execFileSync('openssl',['pkey','-in',secret,'-pubout','-out',env.OPENSANDBOX_DISTRIBUTION_PUBLIC_KEY])
  writeFileSync(join(data,'large'),randomBytes(8*1024*1024))
  umoci('init','--layout',layout)
  umoci('new','--image',layout+':runtime')
  const first=version('v1')
  cpSync(layout,join(publisher,'.cache/oci',first),{recursive:true})
  const a=await migrate(first)
  assert.equal(a.image,first)
  assert.equal(a.packs.length,1)
  assert.deepEqual(keys('PUT').filter(k=>k.includes('/packs/')),[base+pack(a.packs[0])])
  assert.equal(keys('PUT').at(-1),index(first))
  assert.ok(keys('PUT').every(k=>k.startsWith(base)))
  const second=version('v2')
  // 两种旧格式同时存在。只有发布机可显式迁移，不能拼接缺层或损坏的整版归档。
  const manifest=json(join(layout,'blobs/sha256',second))
  const hashes=[second,...[manifest.config,...manifest.layers].map(d=>d.digest.slice(7))]
  const prefix='/opensandbox/oci/images/'+second+'/blobs/sha256/',old='/opensandbox/oci/blobs/sha256/'
  for(const hash of hashes){
    const bytes=readFileSync(join(layout,'blobs/sha256',hash))
    objects.set(prefix+hash,bytes)
    objects.set(old+hash,bytes)
  }
  await bad(cli('mount',second))
  assert.deepEqual(keys('GET'),[index(second)])
  await bad(cli('migrate',second))
  assert.deepEqual(events,[])
  const key=prefix+hashes[2],original=objects.get(key)
  for(const damaged of [null,Buffer.alloc(original.length),Buffer.alloc(original.length+1)]){
    if(damaged)objects.set(key,damaged)
    else objects.delete(key)
    await bad(migrate(second))
    assert.ok(keys('GET').includes(key))
    assert.ok(!events.some(([,k])=>k.startsWith(old)))
    assert.deepEqual(keys('PUT'),[])
    assert.ok(!objects.has(index(second)))
  }
  objects.set(key,original)
  const b=await migrate(second)
  assert.deepEqual(b.packs.filter(p=>p.id===a.packs[0].id),a.packs)
  assert.equal(b.packs.length,2)
  const delta=b.packs.find(p=>p.id!==a.packs[0].id)
  assert.ok(delta.bytes<a.packs[0].bytes)
  assert.deepEqual(keys('PUT').filter(k=>k.includes('/packs/')),[base+pack(delta)])
  assert.equal(keys('PUT').at(-1),index(second))
  assert.ok(keys('PUT').every(k=>k.startsWith(base)))
  const third=version('v2','third')
  const desc=json(join(layout,'blobs/sha256',third))
  for(const hash of [third,desc.config.digest.slice(7)])objects.set(old+hash,readFileSync(join(layout,'blobs/sha256',hash)))
  const c=await migrate(third)
  assert.ok(keys('GET').includes(old+third))
  assert.deepEqual(c.packs,b.packs)
  assert.deepEqual(keys('PUT'),[index(third)])
  assert.deepEqual(await migrate(third),c)
  assert.ok(!keys('PUT').some(k=>k.includes('/packs/')))
  console.log('PASS 仅发布机显式迁移两种旧布局，缺失、损坏和超长对象均拒绝，同域跨模板共享且只上传增量包')

  // 空盘 Worker 首先只取签名索引、元数据和校验树。离线全量校验不能偷偷回源。
  const signed=objects.get(index(third))
  const foreign=JSON.parse(signed)
  delete foreign.signature
  objects.set(index(third),Buffer.from(JSON.stringify(foreign)))
  await bad(cli('mount',third))
  assert.deepEqual(keys('GET'),[index(third)])
  assert.ok(!existsSync(join(dir,'manifests',third+'.json')))
  objects.set(index(third),signed)
  assert.deepEqual(await cli('verify',third),c)
  assert.deepEqual(keys('GET').sort(),[index(third),base+'metadata/'+c.metadata+'.cfs',
    ...c.packs.map(p=>base+'verity/'+p.verity+'.verity')].sort())
  await bad(verify(third))
  assert.equal(await cli('mount',first),join(dir,'roots',first))
  const file=(m,name)=>join(dir,'roots',m.image,name)
  assert.equal(readFileSync(file(a,'version'),'utf8'),'v1')
  assert.deepEqual(readFileSync(file(a,'large')),readFileSync(join(data,'large')))
  // 保留旧归档和已挂载的共享包，坏的差异包仍然必须阻止新版挂载，不能污染本地包目录。
  const keyDelta=base+pack(delta),remote=objects.get(keyDelta),path=join(dir,pack(delta))
  for(const body of [null,remote.subarray(1),Buffer.alloc(remote.length),Buffer.concat([remote,Buffer.alloc(1)])]){
    if(body)objects.set(keyDelta,body)
    else objects.delete(keyDelta)
    await bad(cli('mount',third))
    assert.deepEqual(keys('GET'),[keyDelta])
    assert.ok(!existsSync(path))
    assert.equal(readFileSync(file(a,'version'),'utf8'),'v1')
  }
  objects.set(keyDelta,remote)
  assert.equal(await cli('mount',third),join(dir,'roots',third))
  assert.deepEqual(keys('GET'),[base+pack(delta)])
  assert.equal(readFileSync(file(c,'version'),'utf8'),'v2')
  assert.equal(readFileSync(file(a,'version'),'utf8'),'v1')
  assert.deepEqual(readFileSync(file(c,'large')),readFileSync(file(a,'large')))
  assert.throws(()=>writeFileSync(file(c,'version'),'changed'),e=>e.code==='EROFS')
  const inode=statSync(path).ino
  await cli('mount',third)
  assert.deepEqual(events,[])
  assert.equal(statSync(path).ino,inode)
  await verify(third)
  execFileSync('bash',[cleanup],{env})
  console.log('PASS 空盘节点增量拉取、跨模板共享且各自只读，同版本命中不重复传输，源站损坏包拒绝落盘')
  const bytes=readFileSync(path)
  for(const damaged of [bytes.subarray(1),Buffer.alloc(bytes.length),Buffer.concat([bytes,Buffer.alloc(1)])]){
    writeFileSync(path,damaged)
    await bad(verify(third))
  }
  writeFileSync(path,bytes)
  await verify(third)
  assert.ok(!existsSync(join(tmp,'.cache/oci'))&&!existsSync(join(tmp,'.cache/images')))
  console.log('PASS 验签节点拒绝无签名清单，离线校验拒绝缺包、截断、替换和超长包，修复后复验成功')
}finally{
  server.close()
  execFileSync('bash',[cleanup],{env})
  rmSync(tmp,{recursive:true,force:true})
}
