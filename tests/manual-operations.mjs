// 直接提取手册示例，隔离工作目录。错误只报章节和失败类型，避免泄漏 SDK 配置。
import { assert,client } from './runtime.mjs'
import { spawnSync } from 'node:child_process'
import { mkdtempSync, readFileSync, writeFileSync, rmSync } from 'node:fs'
import { resolve } from 'node:path'
assert.match(process.env.OPENSANDBOX_NAMESPACE,/^opensandbox_test_/)
const {opts,remove}=await client()
const cwd=resolve(mkdtempSync('tests/.manual-ops-'))
const doc=name=>readFileSync('portal/manual-source/'+name+'.md','utf8')
const blocks=name=>doc(name).split(/^## /m).slice(1).map(s=>[s.split('\n')[0],s.match(/^```javascript\n([\s\S]*?)^```/m)[1]])
let id,failed=0
const run=([title,code],pattern)=>{
 const r=spawnSync(process.execPath,['--input-type=module','-e',code],{cwd,timeout:240000,encoding:'utf8',env:{...process.env,E2B_API_KEY:opts.apiKey,SANDBOX_ID:id||''}})
 if(r.status!==0 || !pattern.test(r.stdout)){
  failed++
  console.log('FAIL',title,r.status,r.stderr?.match(/(?:\w*Error|Exception):[^\n]{0,65}/)?.[0]||'输出与文档不符')
 }else console.log('PASS',title)
 return r.stdout
}
try {
 writeFileSync(cwd+'/e2b.mjs',doc('E2B操作指南').match(/^```js\n([\s\S]*?)^```/m)[1])
 const life=blocks('沙箱操作')
 id=run(life[0],/step 1/).match(/rl-[0-9a-f]+/)[0]
 ;[/true true[\s\S]*progress.txt/,/匹配数量 1/,/已释放/,/Z .*Z/,/csv\njson\ncsv/,/true/,/git version[\s\S]*当前分支 main[\s\S]*true/].forEach((pattern,i)=>run(life[i+1],pattern))
 const tools=blocks('运行工具')
 const expected=[/checked 0/,/start[\s\S]*退出码 0/,/行数 2/,/32 100/,/已请求终止 true\s+退出码 137\s+仍在运行 false[\s\S]*ready/,/east,west/,/内容一致 true/,/note.txt .*6/,/demo 1/,/ready[\s\S]*ok/,/页数 5/,/4\n9/,/56/,/mean.*10/,/最终值 42/,/javascript 42\ntypescript 42\npython 42/,/^$/]
 assert.equal(tools.length,expected.length)
 tools.forEach((block,i)=>run(block,expected[i]))
 assert.match(readFileSync(cwd+'/opensandbox-bars.svg','utf8'),/width="60".*width="140".*width="100"/)
 assert.equal(failed,0)
} finally {
 rmSync(cwd,{recursive:true,force:true})
 if(id)await remove(id)
}
