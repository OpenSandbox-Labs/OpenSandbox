// 和官网构建共用示例源，不在测试里另写一套 SDK 调用。
import { python } from '../portal/languages.mjs'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import assert from 'node:assert/strict'

const interpreter = process.env.OPENSANDBOX_GUIDE_PYTHON || 'python3'
const samples = Object.entries(python).flatMap(([id, codes]) =>
  (id === 'resume' ? [codes.join('\n')] : codes).map((code, i) => [id + i, code]).filter(([, code]) => code))
execFileSync(interpreter, ['-c', 'import sys,json\nfor name,src in json.load(sys.stdin): compile(src,name,"exec")'],
  {input: JSON.stringify(samples)})
console.log('PASS Python syntax:', samples.length, 'scripts')
if (process.argv.includes('--live')) {
  assert.match(process.env.OPENSANDBOX_URL || '', /^http:\/\/127\.0\.0\.1:\d+$/)
  assert.ok(process.env.E2B_API_KEY && interpreter.startsWith('/'))
  const cwd = mkdtempSync(join(tmpdir(),'os-manual-'))
  try {
    writeFileSync(join(cwd,'sandbox_config.py'), python.e2b[0])
    const checks = {sdk0:/Records 3[\s\S]*First record 120/,e2b1:/Restored True apple,pear/,
      e2b2:/.*/,create0:/csv/,watch0:/ok/,run0:/checked/,files0:/hello/,code0:/260/,resume0:/batch-07 260/,
      stop0:/Kill requested True\s+Exit code 137\s+Still running False\s+ready/}
    const failures = []
    for (const [name, code] of samples) {
      if (!(name in checks) && !process.argv.slice(2).includes(name)) continue
      const script = name === 'create0' ? python.create.filter(Boolean).join('\n') : code
      writeFileSync(join(cwd, 'example.py'), script)
      try {
        const out = execFileSync(interpreter,['example.py'],{cwd,timeout:180000,encoding:'utf8'})
        assert.match(out,checks[name] || /.*/,name)
        console.log('PASS', name)
      } catch (error) {
        failures.push(name)
        console.error('FAIL',name,error.message.split('\n').at(-1))
      }
    }
    assert.deepEqual(failures, [])
  } finally {
    rmSync(cwd,{recursive:true,force:true})
  }
}
