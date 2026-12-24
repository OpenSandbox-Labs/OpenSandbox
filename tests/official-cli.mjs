// 只在隔离测试租户运行官方 CLI。批量删除使用随机标签，不触碰其他实例。
import { client, assert, root } from './runtime.mjs'
import { Sandbox } from 'e2b'
import { spawnSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
assert.match(process.env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_[0-9a-f]{12}$/)
const {opts,remove}=await client()
const tag=randomUUID()
const cli=(...args)=>{
 const {status,stdout,stderr}=spawnSync('.cache/officialcli/node_modules/.bin/e2b',['sandbox',...args],{
  input:args.includes('cat')?'opensandbox-pipe\n':'',encoding:'utf8',timeout:90000,env:{PATH:process.env.PATH,HOME:process.env.TMPDIR,
  E2B_API_URL:root,E2B_SANDBOX_URL:root,E2B_DOMAIN:'localhost',E2B_API_KEY:opts.apiKey,NO_COLOR:'1',CI:'1'}
 })
 if(status!==0)throw Error(args[0]+' '+status+' '+stderr.replaceAll(opts.apiKey,'[redacted]').slice(0,160))
 return stdout
}
const box=await Sandbox.create('base',{...opts,timeoutMs:240000,metadata:{run:tag}})
const id=box.sandboxId
try{
 assert.ok(cli('list','--format=json','--metadata=run='+tag).includes(id))
 console.log('PASS 官方 CLI 认证、列表和元数据过滤')
 assert.match(cli('exec','--cwd','/tmp','--env','READY=yes',id,'echo "$PWD:$READY"'),/\/tmp:yes/)
 console.log('PASS 官方 CLI 执行命令、环境变量和工作目录')
 assert.match(cli('exec',id,'cat'),/opensandbox-pipe/)
 cli('exec','--background',id,'echo done > /tmp/cli-background')
 assert.match(cli('exec',id,'cat /tmp/cli-background'),/done/)
 console.log('PASS 官方 CLI 标准输入与后台执行')
 const other=await Sandbox.create('base',{...opts,timeoutMs:180000,metadata:{run:randomUUID()}})
 try{
  assert.ok(!cli('list','--format=json','--metadata=run='+tag).includes(other.sandboxId))
  cli('kill','--all','--state=running,paused','--metadata=run='+tag)
  const remaining=cli('list','--format=json')
  assert.ok(!remaining.includes(id)&&remaining.includes(other.sandboxId))
  console.log('PASS 官方 CLI 按标签批量终止且保留其他实例')
  cli('kill',other.sandboxId)
  assert.ok(!cli('list','--format=json').includes(other.sandboxId))
 }finally{await remove(other.sandboxId)}
 assert.ok(!cli('list','--format=json').includes(id))
 console.log('PASS 官方 CLI 按实例终止')
}finally{await remove(id)}
