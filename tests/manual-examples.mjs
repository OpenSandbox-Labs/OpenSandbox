// 只从手册提取示例，避免文档和验收脚本分别维护两份代码。
import assert from 'node:assert/strict'
import {readFileSync, writeFileSync, mkdtempSync, rmSync} from 'node:fs'
import {execFileSync} from 'node:child_process'
import {resolve} from 'node:path'
assert.match(process.env.OPENSANDBOX_NAMESPACE||'',/^opensandbox_test_[a-f0-9]{12}$/)
assert.equal(process.env.OPENSANDBOX_URL,'http://127.0.0.1:'+process.env.OPENSANDBOX_PORT)
const blocks=(page,lang)=>[...readFileSync('portal/manual-source/'+page+'.md','utf8').matchAll(/^```(\w+)\n([\s\S]*?)^```/gm)].filter(m=>m[1]===lang).map(m=>m[2])
const [sdk]=blocks('快速入门','js')
const [first,second,scale,tools]=blocks('实践教程','js')
const cwd=mkdtempSync(resolve('tests/.manual-'))
const run=(file,args)=>execFileSync(file,args,{cwd,encoding:'utf8',timeout:240000})
const js=source=>run(process.execPath,['--input-type=module','-e',source])
try {
  assert.match(js(sdk),/记录数 3\n第一条 120/)
  console.log('PASS SDK')
  // 按读者的目录结构运行原文，避免依赖 OpenSandbox 的 HTTP 示例封装。
  const [config,session,listing,connect]=blocks('E2B操作指南','js')
  writeFileSync(cwd+'/e2b.mjs',config)
  assert.match(js(session),/条目数 2[\s\S]*暂停后 paused\n恢复后 true apple,pear/)
  js(listing)
  console.log('PASS E2B session and list')
  assert.match(run('bash',['-c',blocks('快速入门','bash').at(-1)]),/hello OpenSandbox/)
  console.log('PASS CLI')
  assert.match(js(first+second),/第二轮 batch-07 260/)
  console.log('PASS pause and resume')
  if(process.env.OPENSANDBOX_LOCAL_ELASTIC==='1'){
    const result=js(scale)
    const id=result.match(/沙箱 ID (rl-[a-f0-9]+)/)[1]
    const [metrics,release]=blocks('实践教程','javascript').slice(-2)
    const onBox=source=>js("process.env.SANDBOX_ID='"+id+"'\n"+source)
    try {
      assert.ok(onBox(connect).includes('已连接 '+id+' /home/user'))
      onBox(metrics)
    } finally {
      assert.match(onBox(release),/已释放 true/)
    }
    console.log('PASS local scaling')
  }
  assert.match(js(tools),/sandbox_create/)
  console.log('PASS MCP')
  const [command,files,code]=blocks('执行工具','js')
  assert.match(js(command),/\/home\/user 0/)
  assert.match(js(files),/hello/)
  assert.match(js(code),/260/)
  console.log('PASS commands, files and interpreter')
  const [caps,create,list]=blocks('开发参考','js')
  assert.ok(js(caps).length>0)
  const sid=js(create).trim().split('\n').at(-1)
  assert.match(sid,/^rl-[a-f0-9]+$/)
  try {assert.ok(js(list).includes(sid))} finally {run('opensandboxctl',['kill',sid])}
  console.log('PASS capabilities, create and list')
} finally {rmSync(cwd,{recursive:true,force:true})}
