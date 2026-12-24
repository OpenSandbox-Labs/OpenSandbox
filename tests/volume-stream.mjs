// Linux 隔离节点，直接经 stdin/stdout 调用与 Pod 相同的 Rust 子命令，不连接 Kubernetes 或服务数据库。
import {strict as assert} from 'node:assert'
import {spawnSync,execFileSync} from 'node:child_process'
import {randomBytes} from 'node:crypto'
import {mkdtempSync,readFileSync,existsSync,statSync,rmSync} from 'node:fs'
import {join} from 'node:path'
import {tmpdir} from 'node:os'

assert.equal(process.platform,'linux')
assert.equal(process.getuid(),0,'需要独立 Linux 测试节点的 tmpfs 挂载权限')
const state=mkdtempSync(join(tmpdir(),'opensandbox-volume-stream-'))
const scope='opensandbox_test_'+randomBytes(6).toString('hex')
const sid='rl-probe',id='vol-probe'
const disk=node=>join(state,'runs',scope,'worker',node,'volumes',id,'disk')
function run(node,dir,input,session=sid){
  const env={PATH:process.env.PATH,OPENSANDBOX_STATE:state,OPENSANDBOX_NODE:node,OPENSANDBOX_NAMESPACE:scope,
    OPENSANDBOX_SANDBOX_POD:'1',OPENSANDBOX_POD_SESSION:session}
  const child=spawnSync('./target/debug/opensandbox',['pod-volume',dir,session,id,'16'],{env,input,timeout:15000})
  assert.ifError(child.error)
  assert.equal(child.signal,null)
  return child
}

// 手工构造可信打包器不会生成的归档，用于验证接收端独立执行路径、类型、容量和完成标记校验。
function entry(name,type='0',body='',link='',uid=1000,size=Buffer.byteLength(body)){
  const h=Buffer.alloc(512)
  const oct=(pos,len,n)=>h.write(n.toString(8).padStart(len-1,'0')+'\0',pos,len,'ascii')
  h.write(name,0,100)
  oct(100,8,0o7777)
  oct(108,8,uid)
  oct(116,8,1000)
  oct(124,12,size)
  oct(136,12,0)
  h.fill(32,148,156)
  h.write(type,156,1)
  h.write(link,157,100)
  h.write('ustar\0',257,6)
  h.write('00',263,2)
  oct(148,8,h.reduce((a,b)=>a+b,0))
  return Buffer.concat([h,Buffer.from(body),Buffer.alloc((512-Buffer.byteLength(body)%512)%512)])
}
const root=entry('data','5')
const end=entry('opensandbox-volume-end')
const finish=Buffer.alloc(1024)
const file=entry('data/file','0','one\0two')
const ok=Buffer.concat([root,file,entry('data/link','1','','data/file'),entry('data/alias','2','','file'),end,finish])
const outside=join(state,'outside')
const bad=[
  [entry('data/../outside')],[entry(outside)],[entry('data/file','0','','',0)],
  [entry('data/alias','2','','../outside')],[entry('data/link','1','','../../outside')],
  [entry('data/alias','2','','file'),entry('data/alias/child')],[file,file],
  [entry('data/fifo','6')],[entry('data/device','3')],[entry('data/meta','x','path=/bad')],
  [entry('name','L','x'.repeat(4097)+'\0')],[entry('data/large','0','','',1000,16*1024*1024+1)]
].map(parts=>Buffer.concat([root,...parts,end,finish]))
bad.push(Buffer.concat([root,file,finish]),ok.subarray(0,1027))
// 传输必须收到 tar 的两块结束标记。即使应用级结束条目已抵达，也不能接受半份尾部。
bad.push(ok.subarray(0,-512),ok.subarray(0,-1),Buffer.concat([ok.subarray(0,-512),Buffer.alloc(512,1)]))
try{
  for(const input of bad){
    assert.notEqual(run('test-a','receive',input).status,0)
    assert.ok(!existsSync(outside)&&!existsSync(join(disk('test-a'),'..','outside')))
    assert.ok(!existsSync(join(disk('test-a'),'..','owner')))
    assert.equal(statSync(disk('test-a')).dev,statSync(join(disk('test-a'),'..')).dev)
  }
  assert.equal(run('test-a','receive',ok).status,0)
  assert.notEqual(run('test-a','receive',ok).status,0)
  assert.notEqual(run('test-a','send',undefined,'rl-other').status,0)
  const transfer=run('test-a','send')
  assert.equal(transfer.status,0)
  assert.equal(run('test-b','receive',transfer.stdout).status,0)
  for(const node of ['test-a','test-b']){
    const p=disk(node)
    assert.equal(readFileSync(join(p,'alias'),'utf8'),'one\0two')
    assert.equal(statSync(join(p,'link')).ino,statSync(join(p,'file')).ino)
    assert.equal(statSync(join(p,'file')).mode&0o7000,0)
  }
  console.log('PASS 两个独立工作盘经 Rust 卷管道交接、重复或跨实例请求拒绝，'+bad.length+' 个异常归档不发布')
}finally{
  for(const node of ['test-a','test-b']){
    const p=disk(node)
    if(existsSync(p)&&statSync(p).dev!==statSync(join(p,'..')).dev)execFileSync('/usr/bin/umount',['--',p])
  }
  rmSync(state,{recursive:true,force:true})
}
