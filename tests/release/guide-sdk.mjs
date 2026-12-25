// 直接运行官网双语示例，不另存一份可能与正文漂移的逻辑。
import { readFileSync, writeFileSync, mkdtempSync, rmSync, symlinkSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { resolve } from 'node:path'
import assert from 'node:assert/strict'
import { Sandbox } from 'e2b'
const root = resolve(import.meta.dirname, '../..')
const tmp = mkdtempSync(root + '/tests/.manual-sdk-')
const python = process.env.OPENSANDBOX_GUIDE_PYTHON
assert.ok(python?.startsWith('/'))
assert.match(process.env.OPENSANDBOX_URL || '', /^http:\/\/127\.0\.0\.1:\d+$/)
try {
  const url = process.env.OPENSANDBOX_URL
  const box = await Sandbox.create('base', { apiUrl:url, sandboxUrl:url, apiKey:process.env.E2B_API_KEY, timeoutMs:120000 })
  try {
    const result = execFileSync('java', [root + '/portal/CheckSandbox.java'], {
      env:{...process.env,SANDBOX_ID:box.sandboxId},encoding:'utf8',timeout:30000
    })
    assert.ok(result.includes(box.sandboxId))
    console.log('PASS Java HTTP lookup')
  } finally {
    await box.kill()
  }
  symlinkSync(root + '/sdk', tmp + '/sdk')
  for (const page of ['e2b','serverless']) {
    for (const lang of ['python','ts']) {
      const snippets = ['.md','.zh-CN.md'].map(suffix=>{
        const doc = readFileSync(root + '/docs/guides/' + page + suffix,'utf8')
        return [...doc.matchAll(/^```(python|ts) \[.+?\]\n([\s\S]+?)^```/gm)].find(m=>m[1]===lang)?.[2]
      })
      assert.ok(snippets[0])
      assert.equal(snippets[0],snippets[1])
      const file = tmp + '/job-' + page + (lang==='ts'?'.mts':'.py')
      writeFileSync(file,snippets[0])
      const stdout = execFileSync(lang==='ts'?process.execPath:python,lang==='ts'?['--experimental-strip-types',file]:[file],{
        cwd:tmp,encoding:'utf8',timeout:150000,env:{...process.env,PYTHONPATH:root+'/sdk/python'}
      })
      assert.ok(stdout.includes(page==='e2b'?'count=3':'step=2'))
      console.log('PASS',page,lang,'EN + zh-CN')
    }
  }
} finally { rmSync(tmp,{recursive:true,force:true}) }
