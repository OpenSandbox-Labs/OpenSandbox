const english=document.documentElement.lang==='en'
// 目录和正文在发布时生成。线上与离线版共享锚点，浏览器前进和后退可恢复阅读位置。
const $=s=>document.querySelector(s), all=s=>Array.from(document.querySelectorAll(s))
// 只允许返回当前站点的租户路由，离线版不读浏览器存储。
const back=$('#back')
if(back){
  const path=sessionStorage.getItem('opensandbox.manualReturn')
  if(path&&/^\/sandbox\/[a-z0-9-]+(?:\?.*)?$/.test(path))back.href=path
}
const pages=all('article'), links=all('nav a'), search=$('input'), toc=$('#toc')
const active=(a,on)=>on?a.setAttribute('aria-current','location'):a.removeAttribute('aria-current')
// 仅合并相邻的不同 SDK 语言，保留安装、执行、输出等连续步骤。
for(const fig of all('figure')){
  if(!fig.isConnected)continue
  const caption=fig.querySelector('figcaption'), label=caption.querySelector('span')
  const languages=['Python','TypeScript','Node.js']
  if(!languages.includes(label.textContent))continue
  const samples=new Map([[label.textContent,fig.querySelector('pre')]])
  while(fig.nextElementSibling?.matches('figure')){
    const next=fig.nextElementSibling, lang=next.querySelector('span').textContent
    if(!languages.includes(lang)||samples.has(lang))break
    const pre=next.querySelector('pre')
    samples.set(lang,pre)
    pre.hidden=true
    fig.append(pre)
    next.remove()
  }
  if(samples.size<2)continue
  const group=document.createElement('div')
  group.className='languages'
  group.setAttribute('role','group')
  group.setAttribute('aria-label',(english?'SDK language':'SDK 语言'))
  label.replaceWith(group)
  for(const [name,pre] of samples){
    const button=document.createElement('button')
    button.textContent=name
    button.setAttribute('aria-pressed',String(!pre.hidden))
    button.onclick=()=>{
      for(const item of samples.values())item.hidden=item!==pre
      for(const b of group.children)b.setAttribute('aria-pressed',String(b===button))
    }
    group.append(button)
  }
}
$('#fold').onclick=()=>{for(const d of all('nav details'))d.open=false}
// 目录优先匹配标题和上级分类。只有目录无结果时才查正文，排除上下篇推荐。
const titles=links.map(a=>a.textContent.toLowerCase())
const paths=pages.map(p=>p.querySelector('.crumb').textContent.toLowerCase())
const contents=pages.map(p=>Array.from(p.children)
  .filter(el=>!el.matches('footer,.actions,.crumb')).map(el=>el.textContent).join(' ').toLowerCase())
function filter(){
  const query=search.value.toLowerCase().trim()
  // 先定位同名主题，避免正文和上下篇引用将读者带到相邻页面。
  const matches=titles.includes(query)?titles.map(title=>title===query):paths.map(path=>path.includes(query))
  const inTree=matches.some(Boolean)
  links.forEach((a,i)=>a.hidden=inTree?!matches[i]:!contents[i].includes(query))
  for(const d of all('details').reverse()){
    d.hidden=!d.querySelector('a:not([hidden])')
    if(query&&!d.hidden)d.open=true
    if(!query)d.open=d.parentElement.tagName==='NAV'||!!d.querySelector('[aria-current]')
  }
  $('#empty').hidden=links.some(a=>!a.hidden)
}
search.oninput=filter
search.onkeydown=e=>{
  if(e.key==='Escape'){search.value='';filter()}
  if(e.key==='Enter')links.find(a=>!a.hidden)?.click()
}
function render(){
  const [original,section]=location.hash.slice(1).split('/')
  // 老书签回到保留的同类操作，目录和全文检索只收录当前产品。
  const key=['sts','managed','managed-sts','m2m','delegated'].includes(original)?'headers':
    ['tcp','private-link','vpc','fixed-ip'].includes(original)?'network':
    /^(ram|(?:mount-|append-|dynamic-)?(?:oss|agenticfs|bucket|juice))$/.test(original)?'volumes':original
  const i=Math.max(0,pages.findIndex(p=>p.id===key)), current=pages[i]
  pages.forEach((p,n)=>{p.hidden=n!==i;active(links[n],n===i)})
  document.title=current.querySelector('h1').textContent+(english?' - OpenSandbox User guide':' - OpenSandbox 用户手册')
  const a=links[i]
  // 页内锚点的 hashchange 可能晚于下一次输入，不能清空读者刚填的筛选词。
  if(a.hidden && document.activeElement!==search){search.value='';filter()}
  for(let d=a.closest('details');d;d=d.parentElement.closest('details'))d.open=true
  const nav=$('nav')
  if(a.offsetTop<nav.scrollTop||a.offsetTop+a.offsetHeight>nav.scrollTop+nav.clientHeight)nav.scrollTop=a.offsetTop-nav.clientHeight/3
  toc.replaceChildren()
  toc.scrollTop=0
  const heads=Array.from(current.querySelectorAll('h2'))
  heads.forEach((h,n)=>{
    const t=document.createElement('a')
    t.href='#'+current.id+'/'+n
    t.textContent=h.textContent
    toc.append(t)
  })
  // 只滚动右侧目录，避免定位长文末尾时把正文拉回页首。
  let previous=-1
  window.onscroll=()=>{
    const bottom=scrollY>0&&scrollY+innerHeight>=document.documentElement.scrollHeight-1
    const index=bottom?heads.length-1:Math.max(0,heads.filter(h=>h.getBoundingClientRect().top<110).length-1)
    if(previous===index)return
    previous=index
    const item=toc.children[index]
    if(item){
      const rect=item.getBoundingClientRect(), box=toc.getBoundingClientRect()
      if(rect.top<box.top)toc.scrollTop+=rect.top-box.top
      if(rect.bottom>box.bottom)toc.scrollTop+=rect.bottom-box.bottom
    }
    Array.from(toc.children).forEach((t,j)=>active(t,j===index))
  }
  if(section&&/^\d+$/.test(section)&&heads[section])heads[section].scrollIntoView()
  else window.scrollTo(0,0)
  window.onscroll()
}
window.onhashchange=render
document.addEventListener('click',async e=>{
  const a=e.target.closest('a')
  if(a&&a.hash&&a.hash===location.hash){e.preventDefault();render()}
  const btn=e.target.closest('.copy')
  if(!btn)return
  const markdown=btn.classList.contains('markdown')
  const value=markdown?btn.nextElementSibling.content.textContent:
    btn.closest('figure').querySelector('pre:not([hidden]) code').textContent
  try {
    await navigator.clipboard.writeText(value)
    btn.textContent=(english?'Copied':'已复制')
  } catch {
    // 非安全来源或离线浏览器可能拒绝剪贴板，提供可直接全选复制的纯文本。
    const box=document.createElement('textarea')
    box.readOnly=true
    box.value=value
    box.setAttribute('aria-label',(english?'Copy manually':'手动复制'))
    btn.parentElement.after(box)
    box.select()
    box.onblur=()=>box.remove()
    btn.textContent=(english?'Selected. Copy now':'已选中，请复制')
  }
  setTimeout(()=>btn.textContent=markdown?(english?'Copy Markdown':'复制 MD 格式'):(english?'Copy':'复制'),1800)
})
render()
