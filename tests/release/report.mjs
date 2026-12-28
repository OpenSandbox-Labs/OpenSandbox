// 每次验收只读取一次运行的汇总及同期专项。原始日志不进入报告，避免泄漏环境信息。
import {readFileSync,readdirSync,writeFileSync} from 'node:fs'
import {join} from 'node:path'
import {fileURLToPath} from 'node:url'
import assert from 'node:assert/strict'
const [dir,out] = process.argv.slice(2)
assert(dir && out, 'node tests/release/report.mjs <run-directory> <output-prefix>')
const root=fileURLToPath(new URL('.', import.meta.url))
const modules={identity:'账号与权限',sessions:'沙箱管理',dev:'开发者工具',network:'网络与凭证',data:'文件与存储',templates:'模板与镜像',fleet:'调度与弹性',ops:'运维与观测',platform:'部署与容灾'}
const read=file=>readFileSync(join(dir,file),'utf8')
const files=readdirSync(dir)
const version=files.includes('version')?read('version').trim():''
if(version)assert.match(version,/^\d+\.\d+\.\d+$/)
const product=version?'OpenSandbox v'+version:'OpenSandbox'
const summary=read('summary')
const run=summary.split('\n')[0]
const states=new Map()
// 失败优先，补跑成功不能把同一报告目录中原有的失败抹掉。
for(const line of [summary,...files.filter(x=>x.endsWith('.summary')).map(read)].join('\n').split('\n')){
  const m=line.match(/^(PASS|FAIL) ([a-z0-9-]+)(?: · \d+ s)?$/)
  if(m && states.get(m[2])!=='FAIL') states.set(m[2],m[1])
}
const rows=[], logs=new Map()
for(const [name,label] of Object.entries(modules)){
  const cases=readFileSync(join(root,name+'.tsv'),'utf8').trimEnd().split('\n')
  for(const [i,line] of cases.entries()){
    const fields=line.split('\t')
    assert(fields.length===5 && fields.every(Boolean),name+' '+(i+1))
    const [sub,feature,expected,stage,mark]=fields
    assert(/^[a-z0-9-]+$/.test(stage))
    let result='待实测'
    if(stage==='-') result='待补测'
    if(states.get(stage)==='FAIL') result='失败'
    if(states.get(stage)==='PASS'){
      if(!logs.has(stage)) logs.set(stage,files.includes(stage+'.log')?read(stage+'.log').split('\n'):[])
      const lines=logs.get(stage)
      result=lines.length && (mark==='@exit'||lines.some(x=>x.includes(mark)&&!/^\s*(?:SKIP|FAIL|跳过)|\.\.\. ignored/.test(x)))?'✅':'缺证据'
    }
    if(mark==='@duration' && result!=='失败'){
      const matches=files.filter(x=>/^endurance-\d+-\d+\.json$/.test(x))
      if(matches.length===1){
        const r=JSON.parse(read(matches[0]))
        result=r.stopped?'中断':!r.complete?'未完成':r.passed && r.seconds>=259200 && r.durationMs>=259200000 && r.goal>=9990 && r.metrics.all.requests>0 && r.metrics.all.outcomes.ok/r.metrics.all.requests>=0.999?'✅':'失败'
      }
    }
    rows.push([name.toUpperCase()+'-'+String(i+1).padStart(3,'0'),label,sub,feature,expected,result,stage,mark])
  }
}
const head=['编号','模块','子模块','功能','操作与预期结果','验收','阶段','证据标记']
const quote=s=>'"'+s.replaceAll('"','""')+'"'
writeFileSync(out+'.csv','\ufeff'+[head,...rows].map(r=>r.map(quote).join(',')).join('\r\n'))
const esc=s=>s.replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;')
const html=(tag,values)=>values.map(v=>'<'+tag+'>'+esc(v)+'</'+tag+'>').join('')
const passed=rows.filter(r=>r[5]==='✅').length
const clean=/^验收 \S+ · [a-f0-9]{40}$/.test(run)&&summary.includes('\n全部通过 · '+run.split(' · ')[1]+' · ')&&![...states.values()].includes('FAIL')&&passed===rows.length
const title=passed+' / '+rows.length+' 项通过 · '+(clean?'测试门禁通过':'暂缓发布')
writeFileSync(out+'.html',`<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>${product} · 验收</title>
<style>body{margin:32px;color:#182032;font:14px/1.55 system-ui}h1{margin:0;font-size:24px}p,small{color:#506077}input,select{padding:8px 12px;border:1px solid #bac6d6;border-radius:6px;background:white;margin-right:8px}table{width:100%;border-collapse:collapse;margin-top:16px}td,th{text-align:left;vertical-align:top;border-bottom:1px solid #e6ebf0;padding:10px;overflow-wrap:anywhere}th{position:sticky;top:0;background:#eef3fa}td:nth-child(5){width:28%}td:nth-child(8){width:22%;color:#52647e}td:nth-child(6){white-space:nowrap;color:#a24109}tr:hover{background:#f4f8ff}</style>
<h1>${product} · ${title}</h1><p>${esc(run)} · 多项断言可共用同一阶段。@exit 表示整组退出成功，@duration 核对完整持续时间和请求成功率。</p>
<select id="module"><option value="">全部模块</option>${html('option',Object.values(modules))}</select><select id="status"><option value="">全部结果</option><option>未通过及待验</option>${html('option',[...new Set(rows.map(r=>r[5]))])}</select><input type="search" placeholder="查找功能或证据"><b></b>
<table><thead><tr>${html('th',head)}</tr></thead><tbody>${rows.map(r=>'<tr>'+html('td',r)+'</tr>').join('')}</tbody></table>
<script>const [mod,st,q]=document.querySelectorAll('select,input');function filter(){let n=0,p=0;for(const r of document.querySelectorAll('tbody tr')){const v=r.cells[5].textContent;r.hidden=!!((mod.value&&r.cells[1].textContent!==mod.value)||(st.selectedIndex===1?v==='✅':st.value&&st.value!==v)||!r.textContent.toLowerCase().includes(q.value.toLowerCase()));if(!r.hidden){n++;if(v==='✅')p++}}document.querySelector('b').textContent=p+' / '+n+' 项通过'}document.oninput=filter;filter()</script></html>`)
console.log(title)
for(const m of Object.values(modules)){
 const list=rows.filter(r=>r[1]===m)
 console.log(m,list.filter(r=>r[5]==='✅').length,list.length)
}
for(const status of ['失败','缺证据','待实测','待补测'])console.log(status,[...new Set(rows.filter(r=>r[5]===status).map(r=>r[6]))].join(' '))
if(!clean)process.exitCode=1
