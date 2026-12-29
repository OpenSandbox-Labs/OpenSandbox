// 记录实际传输的完整对象名和正文。两份清单即使有相同层，也必须能够各自独立恢复。
import assert from 'node:assert/strict'
import {execFile,execFileSync} from 'node:child_process'
import {randomBytes,createHash} from 'node:crypto'
import {mkdtempSync,readFileSync,writeFileSync,statSync,rmSync,mkdirSync,existsSync} from 'node:fs'
import {createServer} from 'node:http'
import {tmpdir} from 'node:os'
import {join} from 'node:path'
import {promisify} from 'node:util'

const tmp=mkdtempSync(join(tmpdir(),'oci-images-')),layout=join(tmp,'layout'),data=join(tmp,'data'),worker=join(tmp,'worker')
const objects=new Map(),events=[]
const server=createServer(async(req,res)=>{
  const key=req.url
  if(req.method==='PUT'){
    const parts=[]
    for await(const buf of req) parts.push(buf)
    const body=Buffer.concat(parts)
    assert.equal(createHash('sha256').update(body).digest('hex'),key.split('/').at(-1))
    objects.set(key,body)
    events.push(['PUT',key,body.length])
    return res.end()
  }
  if(!objects.has(key)) return res.writeHead(404).end()
  if(req.method==='HEAD') return res.end()
  assert.equal(req.method,'GET')
  const body=objects.get(key)
  events.push(['GET',key,body.length])
  res.end(body)
})
const umoci=(...args)=>execFileSync('umoci',args)
const json=path=>JSON.parse(readFileSync(path))
const prefix=id=>'/opensandbox/oci/images/'+id+'/blobs/sha256/'
const old='/opensandbox/oci/blobs/sha256/'
const keys=op=>events.filter(([method])=>method===op).map(([,key])=>key).sort()
async function transfer(id,publish=false){
  const env={...process.env,IMAGE_TRANSFER_ROOT:tmp,IMAGE_TRANSFER_ID:id,OPENSANDBOX_STATE:tmp,
    OPENSANDBOX_ARTIFACT_BUCKET:'opensandbox',OPENSANDBOX_ARTIFACT_ENDPOINT:'http://127.0.0.1:'+server.address().port}
  delete env.OPENSANDBOX_CONFIG_DIR
  delete env.OPENSANDBOX_LAZY_DIR
  if(publish)env.IMAGE_TRANSFER_PUBLISH='1'
  else delete env.IMAGE_TRANSFER_PUBLISH
  events.length=0
  const {stdout}=await promisify(execFile)('cargo',['test','--locked','--bin','opensandbox','image::tests::transfer_fixture','--','--ignored'],{env})
  assert.match(stdout,/1 passed; 0 failed/)
}
async function version(value,label){
  if(label) umoci('config','--image',layout+':runtime','--config.label','revision='+label)
  else {
    writeFileSync(join(data,'version'),value)
    execFileSync('tar',['-C',data,'-cf',join(tmp,'layer.tar'),...(value==='v1'?['large','version']:['version'])])
    umoci('raw','add-layer','--image',layout+':runtime',join(tmp,'layer.tar'))
  }
  const id=json(join(layout,'index.json')).manifests[0].digest.slice(7)
  const manifest=json(join(layout,'blobs/sha256',id))
  const hashes=[id,...[manifest.config,...manifest.layers].map(d=>d.digest.slice(7))]
  const expected=hashes.map(h=>prefix(id)+h).sort()
  await transfer(id,true)
  const root=join(worker,'images',id)
  assert.equal(readFileSync(join(root,'version'),'utf8'),value)
  assert.deepEqual(readFileSync(join(root,'large')),readFileSync(join(data,'large')))
  const counts={}
  for(const op of ['GET','PUT']){
    assert.deepEqual(keys(op),expected)
    counts[op]=events.filter(([method])=>method===op).reduce((sum,[,,n])=>sum+n,0)
  }
  assert.equal(events.filter(([method])=>method==='PUT').at(-1)[1],prefix(id)+id)
  console.log(JSON.stringify({version:value,bodyBytes:counts}))
  return {id,hashes,root:statSync(join(root,'large')).ino,blob:statSync(join(worker,'oci',id,'blobs/sha256',hashes[2])).ino}
}
try{
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve))
  for(const key of ['artifact-access','artifact-secret'])writeFileSync(join(tmp,key),randomBytes(16).toString('hex'))
  mkdirSync(data)
  writeFileSync(join(data,'large'),randomBytes(8*1024*1024))
  umoci('init','--layout',layout)
  umoci('new','--image',layout+':runtime')
  const first=await version('v1'), second=await version('v2'), third=await version('v2','third')
  assert.equal(first.hashes[2],second.hashes[2])
  assert.deepEqual(second.hashes.slice(2),third.hashes.slice(2))
  for(const field of ['blob','root'])assert.equal(new Set([first,second,third].map(v=>v[field])).size,3)
  for(const path of ['oci-blobs','oci-roots'])assert.ok(!existsSync(join(worker,path)))
  for(const path of ['oci','images'])rmSync(join(worker,path,second.id),{recursive:true})
  await transfer(third.id,true)
  assert.deepEqual(events,[])
  assert.equal(statSync(join(worker,'images',third.id,'large')).ino,third.root)
  console.log('PASS 独立镜像副本、标签换版不硬链、同版本不重复传输')
  // 桶中同时存在完整的老格式。新格式缺对象或内容损坏时绝不能从旧格式拼装。
  const {id,hashes}=third
  const shared=prefix(id)+hashes[2]
  for(const hash of hashes)objects.set(old+hash,objects.get(prefix(id)+hash))
  rmSync(worker,{recursive:true})
  for(const bad of [null,Buffer.alloc(objects.get(shared).length),Buffer.alloc(objects.get(shared).length+1)]){
    if(bad)objects.set(shared,bad)
    else objects.delete(shared)
    await assert.rejects(transfer(id),e=>/transfer_fixture .*FAILED/.test(e.stdout))
    assert.ok(!existsSync(join(worker,'oci',id))&&!existsSync(join(worker,'images',id)))
    assert.ok(keys('GET').every(key=>key.startsWith(prefix(id))))
  }
  objects.delete(prefix(id)+id)
  await transfer(id)
  assert.deepEqual(keys('GET'),hashes.map(hash=>old+hash).sort())
  assert.deepEqual(keys('PUT'),[])
  assert.deepEqual(readFileSync(join(worker,'images',id,'large')),readFileSync(join(data,'large')))
  console.log('PASS 缺失、损坏和超长对象均拒绝，升级前清单只读兼容')
}finally{
  server.close()
  rmSync(tmp,{recursive:true,force:true})
}
