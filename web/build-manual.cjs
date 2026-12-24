// 文档发布时使用 marked 15.0.12，部署时仅分发已生成的静态文件。
const {marked}=require('marked')
const {readFileSync:read,writeFileSync:write}=require('node:fs')
process.chdir(__dirname)
const anchors=new Map()
for(const english of [false,true]){
const base=english?'help/en/':'help/'
const source={}
for(const [file,ids] of Object.entries({
  E2B操作指南:'e2b',接口调用准备:'setup',应用与用量:'browser objects images cost',快速入门:'prepare sdk cli',工作区:'keys members switch quota',实例:'create pause auto resize delete template pool',
  执行工具:'compat commands files code opensandboxctl',数据与网络:'network preview domains headers volumes mount snapshot monitor events',
  沙箱操作:'new connect list kill timeout env metadata git',
  运行工具:'run stream background pty stop read transfer stat file-metadata watch run-code contexts results analysis code-stream languages charts',
  网络操作:'http custom-domain private audit update-network',
  凭证管理:'credential-limits',
  管理操作:'qos market build install auth cli-kill cli-run log-config',
  持久化存储:'append-volume storage-errors',
  实践教程:'resume scale mcp',开发参考:'api lifecycle data options errors'
})){
  const pages=read(base+file+'.md','utf8').trim().split(/^## /m).slice(1)
  if(pages.length!==ids.split(' ').length)throw Error(file)
  ids.split(' ').forEach((id,i)=>{
    const [title,...content]=pages[i].split('\n')
    source[id]={title,body:content.join('\n'),file}
  })
}
const tree={
  快速入门:['prepare','sdk','e2b','cli'],
  操作指南:['compat','keys',{
    'Team 管理':['qos','quota','members','switch'],
    沙箱:['create','new','connect','list','kill','pause','timeout','env','metadata','git','auto','resize','delete','browser'],
    模板:['market','template','build','pool','images'],
    命令:['commands','run','stream','background','pty','stop'],
    文件系统:['files','read','transfer','stat','file-metadata','watch'],
    代码解释器:['code','run-code','contexts','results','analysis','code-stream','languages','charts'],
    网络:[{沙箱访问:['http','custom-domain','private','preview','domains'],
      沙箱出网:['network','audit'],
      凭证注入:['headers','credential-limits']},'update-network'],
    命令行工具:['install','auth','cli-kill','cli-run','opensandboxctl'],
    持久化存储:['volumes','mount','append-volume','objects','storage-errors']
  },'snapshot',{'监控 & 日志':['monitor','events','log-config','cost']}],
  实践教程:['resume','scale','mcp'],
  开发参考:['setup',{'API 参考':['api','lifecycle','data']},'options','errors']
}
// 将原文放在惰性模板中，避免搜索命中隐藏内容或 Markdown 被当作 HTML 执行。
const escapeText=text=>text.replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;')
const order=[]
function nav(items,trail){
  return items.map(row=>{
    if(typeof row==='string'){
      order.push(row)
      source[row].trail=trail.join('<i></i>')
      return '<a href="#'+row+'">'+source[row].title+'</a>'
    }
    return Object.entries(row).map(([label,children])=>'<details'+(trail.length?'':' open')+'><summary>'+label+'</summary>'+nav(children,trail.concat(label))+'</details>').join('')
  }).join('')
}
const menu=nav([tree],[])
if(new Set(order).size!==Object.keys(source).length)throw Error('目录缺页')
const link=(id,text)=>id?'<a href="#'+id+'"><small>'+text+'</small>'+source[id].title+'</a>':'<span></span>'
const articles=order.map((id,i)=>{
  const {title,body,trail}=source[id]
  const html=marked.parse(body).replace(/<h3>/g,'<h2>').replace(/<\/h3>/g,'</h2>').replace(/<pre><code class="language-(\w+)">([\s\S]*?)<\/code><\/pre>/g,(_,lang,code)=>
    '<figure><figcaption><span>'+({javascript:'Node.js',js:'Node.js',python:'Python',py:'Python',typescript:'TypeScript',ts:'TypeScript',bash:'Bash',json:'JSON',text:'输出结果'}[lang]||lang)+'</span><button type="button" class="copy">复制</button></figcaption><pre><code>'+code+'</code></pre></figure>')
  const sections=Array.from(body.matchAll(/^### (.*)$/gm),m=>m[1])
  // 操作页优先展示 SDK，用独立链接区分 OpenSandbox 管理接口的鉴权方式。
  const entry=english?anchors.get(id):sections.findIndex(h=>/适用范围与替代方案|使用 E2B SDK|运行前台命令|写入、重命名|在两个单元|CLI 与 SDK|步骤一：安装 SDK|对应的 SDK 方法/.test(h))
  // 两版使用同一篇章和小节编号，切换语言后仍停在相同示例。
  if(!english)anchors.set(id,entry)
  else if(entry>=sections.length)throw Error(id+' missing SDK section')
  if(trail.includes('操作指南')&&entry<0)throw new Error(title+' 缺少 E2B 使用说明')
  const markdown=escapeText('# '+title+'\n\n'+body.trim()+'\n')
  const shortcuts='<div class="actions"><button type="button" class="copy markdown">复制 MD 格式</button><template>'+markdown+'</template>'+(entry<0?'':'<div class="jump"><a href="#'+id+'/'+entry+'">' + (/适用范围与替代方案|scope and alternatives/i.test(sections[entry])?sections[entry]:'使用 E2B SDK') + ' ↓</a><a href="#e2b">SDK 接入与示例</a></div>')+'</div>'
  return '<article id="'+id+'"'+(i?' hidden':'')+'><small class="crumb"><a href="#prepare">智能体沙箱</a><i></i>'+trail+'<i></i><span>'+title+'</span></small><h1>'+title+'</h1>'+shortcuts+html+'<footer>'+link(order[i-1],'上一篇')+link(order[i+1],'下一篇')+'</footer></article>'
}).join('\n')
const page=offline=>'<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>OpenSandbox 用户手册</title><style>'+read('manual.css')+'</style><body><header>'+read('opensandbox.svg')+'<strong>OpenSandbox</strong><span>智能体沙箱用户手册</span>'+(offline?'':'<button id="language" type="button">'+(english?'简体中文':'English')+'</button><a id="back" href="/sandbox/instances">返回控制台</a>')+'</header><main><aside><div class="tree-title"><strong>智能体沙箱</strong><button type="button" id="fold" aria-label="折叠全部目录" title="折叠全部目录"><svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4"><path d="M2 2h12M2 14h12M5 5l3 2 3-2M5 11l3-2 3 2"/></svg></button></div><input type="search" aria-label="搜索文档" placeholder="在目录中筛选"><nav aria-label="文档目录">'+menu+'<div id="empty" hidden>未找到相关文档</div></nav></aside><div style="min-width:0">'+articles+'</div><section><b>本文目录</b><div id="toc"></div></section></main>'+(offline?'<script>'+read('manual.js')+'</script>':'<script src="/assets/locale.js"></script><script src="/assets/manual.js"></script>')+'</body></html>'
const labels={
  "智能体沙箱用户手册": "User guide",
  "智能体沙箱": "Agent sandboxes",
  "用户手册": "User guide",
  "复制 MD 格式": "Copy Markdown",
  "复制": "Copy",
  "输出结果": "Output",
  "返回控制台": "Back to console",
  "折叠全部目录": "Collapse all",
  "搜索文档": "Search documentation",
  "在目录中筛选": "Filter topics",
  "文档目录": "Documentation",
  "未找到相关文档": "No matching topics",
  "本文目录": "On this page",
  "上一篇": "Previous",
  "下一篇": "Next",
  "使用 E2B SDK": "Use the E2B SDK",
  "SDK 接入与示例": "SDK setup and examples",
  "快速入门": "Quickstart",
  "操作指南": "Guides",
  "Team 管理": "Teams",
  "沙箱访问": "Inbound access",
  "沙箱出网": "Outbound traffic",
  "沙箱": "Sandboxes",
  "模板": "Templates",
  "命令行工具": "CLI",
  "命令": "Commands",
  "文件系统": "File system",
  "代码解释器": "Code interpreter",
  "网络": "Networking",
  "凭证注入": "Credential injection",
  "持久化存储": "Persistent storage",
  "监控 & 日志": "Monitoring & logs",
  "实践教程": "Tutorials",
  "开发参考": "Developer reference",
  "API 参考": "API reference"
}
let output=page(false)
if(english){
  output=output.replace('lang="zh-CN"','lang="en"')
  for(const [key,label] of Object.entries(labels))output=output.replaceAll(key,label)
}
write(english?'manual.en.html':'manual.html',output)
if(!english&&process.env.OPENSANDBOX_OFFLINE_HELP)write(process.env.OPENSANDBOX_OFFLINE_HELP,page(true))
console.log(base,order.length)
}
