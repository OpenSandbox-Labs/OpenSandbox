// 仅移走独立测试租户新建的版本，绝不改写基础镜像或清空整机页缓存。
import {promisify} from "node:util"
import {execFile,execFileSync,spawnSync} from 'node:child_process'
import {readFileSync,renameSync,statSync,existsSync,rmSync} from 'node:fs'
import {join} from 'node:path'
import {Sandbox} from '@e2b/code-interpreter'
import {client,assert,save} from './runtime.mjs'
const shared=process.env.OPENSANDBOX_LAZY_DIR
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.ok(shared && process.env.OPENSANDBOX_ARTIFACT_ENDPOINT)
const run=(cmd,...args)=>execFileSync(cmd,args,{encoding:'utf8',timeout:180000}).trim()
const owner=await client()
const template=await owner.ui('templates',{name:'lazy-'+Date.now(),cpuCount:0.5})
const id=template.imageDigest
assert.match(id,/^[a-f0-9]{64}$/)
assert.notEqual(id,readFileSync('.cache/image','utf8').trim())
const root='.cache/images/'+id, layout='.cache/oci/'+id, pin='.cache/lazy-pins/'+id
assert.ok(!existsSync(pin)&&existsSync(root)&&existsSync(layout))
const rows=[]
const useS3=process.env.LAZY_SDK_TEST==='s3'
const publish=useS3?shared+'-publish':shared
let remote
try{
  run('bash','deploy/lazy-image.sh','.cache',id,publish,'erofs')
  const hash=readFileSync(pin,'utf8').trim().slice(6)
  assert.match(hash,/^[a-f0-9]{64}$/)
  const total=statSync(join(publish,hash,'root.erofs')).size
  if(useS3)remote=await (await import('./lazy-remote.mjs')).remote(publish,shared)
  renameSync(root,root+'.held')
  renameSync(layout,layout+'.held')
  const n=Number(process.env.LAZY_ROUNDS||5)
  assert.ok(n>0 && Number.isInteger(n))
  for(let i=0;i<n;i++){
    await remote?.reset()
    const start=performance.now()
    const box=await Sandbox.create(template.id,owner.opts)
    try{
      const created=performance.now()-start
      const cmd=await box.commands.run('printf lazy-ready')
      const first=performance.now()-start
      assert.equal(cmd.exitCode,0)
      assert.equal(cmd.stdout,'lazy-ready')
      assert.equal(run('findmnt','-n','-M',root,'-o','FSTYPE'),'erofs')
      const dev=run('findmnt','-n','-M',root,'-o','MAJ:MIN')
      const bytes=Number(readFileSync('/sys/dev/block/'+dev+'/stat','utf8').trim().split(/\s+/)[2])*512
      assert.ok(bytes>0 && bytes<total && !existsSync(layout))
      const network=remote?.bytes()
      if(remote)assert.ok(network>0 && network<total,JSON.stringify({network,total}))
      rows.push({created,first,bytes,total,network})
    }finally{await box.kill()}
    // 卸载会等待未完成的预读，必须让同进程 HTTP 代理继续响应。
    await promisify(execFile)('umount',[root])
  }
  const times=rows.map(r=>r.first).sort((a,b)=>a-b)
  const summary={n,p50:times[Math.ceil(.50*n)-1],p99:times[Math.ceil(.99*n)-1],total,maxRead:Math.max(...rows.map(r=>r.bytes))}
  if(remote)summary.maxNetwork=Math.max(...rows.map(r=>r.network))
  save('lazy-sdk',{summary,rows})
  console.log('PASS E2B EROFS',JSON.stringify(summary))
}finally{
  if(existsSync(root+'.held')){
    if(spawnSync('mountpoint',['-q',root]).status===0)await promisify(execFile)('umount',[root])
    renameSync(root+'.held',root)
  }
  if(existsSync(layout+'.held'))renameSync(layout+'.held',layout)
  await remote?.close()
  rmSync(pin,{force:true})
  await owner.logout()
}
