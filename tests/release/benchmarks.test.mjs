// 在临时站点演练导入和重放，测试数据不得覆盖仓库里的真实样本。
import assert from 'node:assert/strict'
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { spawnSync } from 'node:child_process'

const root=mkdtempSync(join(tmpdir(),'benchmark-test-'))
const put=(file,body)=>writeFileSync(join(root,file),typeof body==='string'?body:JSON.stringify(body))
const run=(ok,...args)=>{
  const result=spawnSync(process.execPath,['tests/render-benchmarks.mjs',...args],{cwd:root,encoding:'utf8'})
  assert.equal(result.status===0,ok,ok?result.stderr:'unexpectedly accepted '+args[0])
  return result.stdout
}
try{
  for(const dir of ['tests/release','docs/benchmarks','site','a','b'])mkdirSync(join(root,dir),{recursive:true})
  for(const file of ['README.md','README.zh-CN.md','docs/benchmarks.md','docs/benchmarks.zh-CN.md','site/index.html'])
    put(file,'<!-- benchmarks -->\n<!-- /benchmarks -->')
  copyFileSync(new URL('../render-benchmarks.mjs',import.meta.url),join(root,'tests/render-benchmarks.mjs'))
  copyFileSync(new URL('./density.mjs',import.meta.url),join(root,'tests/release/density.mjs'))
  const groups=['warm','image','fork','pause','resume','lightPause','lightResume']
  const values=Object.fromEntries(['native','warmAPI',...groups].map(g=>[g,[1,2]]))
  const series={version:'v1.0.0',kind:'source',first:{rounds:2,values,host:{}},repeat:[]}
  put('docs/benchmarks/measurements.json',{current:series,baseline:series})
  const samples=[1,2].flatMap(round=>groups.map(group=>({group,round,apiMs:4*round,resultMs:10*round})))
  const batch={host:{logicalCPUs:4,memoryBytes:2**32},rounds:2,concurrency:1,cleanupErrors:[],samples}
  for(const [i,name] of ['a','b'].entries()){
    put(name+'/startup-v16.json',{...batch,startedUTC:new Date(i*1000).toISOString()})
    put(name+'/inline-startup.json',{n:2,samples:[7,1]})
  }
  const args=['--import','v1.1.0','source']
  run(false,...args,'b','a')
  run(true,...args,'a','b')
  run(false,...args,'b')
  run(true,'--check')
  const release=run(true,'--release')
  for(const file of ['README.md','site/index.html']){
    const body=readFileSync(join(root,file),'utf8')
    assert(body.includes('10.00')&&body.includes('20.00')&&body.includes('1.00'))
  }
  assert(release.includes('10.00 | 20.00'))
  // 官网的「测试方法」要能直接查到首页展示的中位数，同时保留与发布说明一致的 P95。
  for(const suffix of ['', '.zh-CN']){
    const table=readFileSync(join(root,'README'+suffix+'.md'),'utf8').split('\n')
      .filter(line=>/^\| [^|]+ \| \d+\.\d+ \|/.test(line))
    assert.equal(table.length,9)
    const method=readFileSync(join(root,'docs/benchmarks'+suffix+'.md'),'utf8')
    const published=suffix?run(true,'--release','zh'):release
    for(const row of table) {
      assert(method.includes(row),row)
      assert(published.includes(row),row)
    }
  }
  put('a/startup-v16.json',{...batch,startedUTC:new Date().toISOString(),cleanupErrors:['failed']})
  run(false,'--import','v1.2.0','source','a')
  put('fake.json',{passed:true,simulatedHostId:true})
  run(false,'--migration','v1.1.0','fake.json')
  put('incomplete.json',{target:'idle',seconds:3600,cleaned:true,levels:[{passed:true,holdMs:3600000,verified:200}]})
  run(false,'--density','v1.1.0','incomplete.json')
  put('site/index.html','<!-- benchmarks -->\nwrong\n<!-- /benchmarks -->')
  run(false,'--check')
  console.log('PASS benchmark preserves first sample, percentiles and rejects drift or simulated transfers')
}finally{rmSync(root,{recursive:true,force:true})}
