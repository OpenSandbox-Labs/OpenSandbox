// 本地 HTTP 端点记录真正传过的对象正文，独立于 Worker 的命中统计。
import assert from 'node:assert/strict'
import {execFile,execFileSync} from 'node:child_process'
import {randomBytes,createHash} from 'node:crypto'
import {mkdtempSync,readFileSync,writeFileSync,statSync,rmSync,mkdirSync,renameSync} from 'node:fs'
import {createServer} from 'node:http'
import {tmpdir} from 'node:os'
import {join} from 'node:path'
import {promisify} from 'node:util'

const tmp=mkdtempSync(join(tmpdir(),'oci-delta-')),layout=join(tmp,'layout'),data=join(tmp,'data')
const objects=new Map(),events=[]
const server=createServer(async(req,res)=>{
  const hash=req.url.split('/').at(-1)
  if(req.method==='PUT'){
    const parts=[]
    for await(const buf of req) parts.push(buf)
    const body=Buffer.concat(parts)
    assert.equal(createHash('sha256').update(body).digest('hex'),hash)
    objects.set(hash,body)
    events.push(['PUT',hash,body.length])
    return res.end()
  }
  if(!objects.has(hash)) return res.writeHead(404).end()
  if(req.method==='HEAD') return res.end()
  assert.equal(req.method,'GET')
  const body=objects.get(hash)
  events.push(['GET',hash,body.length])
  res.end(body)
})
const umoci=(...args)=>execFileSync('umoci',args)
const json=path=>JSON.parse(readFileSync(path))
async function version(value,label){
  if(label) umoci('config','--image',layout+':runtime','--config.label','revision='+label)
  else {
    writeFileSync(join(data,'version'),value)
    execFileSync('tar',['-C',data,'-cf',join(tmp,'layer.tar'),...(value==='v1'?['large','version']:['version'])])
    umoci('raw','add-layer','--image',layout+':runtime',join(tmp,'layer.tar'))
  }
  const id=json(join(layout,'index.json')).manifests[0].digest.slice(7)
  const manifest=json(join(layout,'blobs/sha256',id))
  const expected=[id,manifest.config.digest.slice(7),...(label?[]:[manifest.layers.at(-1).digest.slice(7)])].sort()
  const env={...process.env,IMAGE_TRANSFER_ROOT:tmp,IMAGE_TRANSFER_ID:id,OPENSANDBOX_STATE:tmp,
    OPENSANDBOX_ARTIFACT_ENDPOINT:'http://127.0.0.1:'+server.address().port}
  delete env.OPENSANDBOX_CONFIG_DIR
  events.length=0
  await promisify(execFile)('cargo',['test','--locked','--bin','opensandbox','incremental::tests::transfer_fixture','--','--ignored'],{env})
  const root=join(tmp,'worker/images',id)
  assert.equal(readFileSync(join(root,'version'),'utf8'),value)
  assert.deepEqual(readFileSync(join(root,'large')),readFileSync(join(data,'large')))
  const counts={}
  for(const op of ['GET','PUT']){
    const records=events.filter(([method])=>method===op)
    assert.deepEqual(records.map(([,hash])=>hash).sort(),expected)
    counts[op]=records.reduce((sum,[,,n])=>sum+n,0)
    if(value==='v2')assert.ok(counts[op]<65536)
  }
  console.log(JSON.stringify({version:value,bodyBytes:counts}))
  return {id,root:statSync(join(root,'large')).ino,blob:statSync(join(tmp,'worker/oci',id,'blobs/sha256',manifest.layers[0].digest.slice(7))).ino}
}
try{
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve))
  for(const key of ['artifact-access','artifact-secret'])writeFileSync(join(tmp,key),randomBytes(16).toString('hex'))
  mkdirSync(data)
  writeFileSync(join(data,'large'),randomBytes(8*1024*1024))
  umoci('init','--layout',layout)
  umoci('new','--image',layout+':runtime')
  const first=await version('v1'), second=await version('v2')
  assert.equal(first.blob,second.blob)
  assert.notEqual(first.root,second.root)
  const third=await version('v2','third')
  assert.equal(second.root,third.root)
  // 即使共享文件，删除旧目录不能破坏新版本。陈旧索引必须回退解包。
  rmSync(join(tmp,'worker/images',second.id),{recursive:true})
  assert.equal(statSync(join(tmp,'worker/images',third.id,'large')).ino,third.root)
  rmSync(join(tmp,'worker/images',third.id),{recursive:true})
  await version('v2','fourth')
  // 新 Worker 只有只读缓存入口。故意破坏对端基础层后，必须单独回源该层。
  const source=join(tmp,'peer'),worker=join(tmp,'worker')
  renameSync(worker,source)
  const peerEnv={...process.env,IMAGE_TRANSFER_ROOT:tmp,IMAGE_TRANSFER_ID:third.id,OPENSANDBOX_STATE:tmp,
    OPENSANDBOX_BLOB_PEERS:join(source,'oci-blobs'),OPENSANDBOX_ARTIFACT_ENDPOINT:'http://127.0.0.1:'+server.address().port}
  delete peerEnv.OPENSANDBOX_CONFIG_DIR
  const base=json(join(layout,'blobs/sha256',third.id)).layers[0].digest.slice(7)
  for(const broken of [false,true]){
    rmSync(worker,{recursive:true,force:true})
    if(broken) {
      const path=join(source,'oci-blobs/sha256',base)
      writeFileSync(path,Buffer.alloc(statSync(path).size))
    }
    events.length=0
    await promisify(execFile)('cargo',['test','--locked','--bin','opensandbox','incremental::tests::transfer_fixture','--','--ignored'],{env:peerEnv})
    assert.deepEqual(events.filter(([op])=>op==='GET').map(e=>e[1]).sort(),(broken?[third.id,base]:[third.id]).sort())
    assert.deepEqual(readFileSync(join(worker,'images',third.id,'large')),readFileSync(join(data,'large')))
  }
  console.log('PASS 跨 Worker 复用已验证层，损坏层独立回源')
  console.log('PASS 独立 Worker 相同层链复用 inode、不同层链隔离、删除和陈旧索引回退')
}finally{
  server.close()
  rmSync(tmp,{recursive:true,force:true})
}
