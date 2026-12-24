// 仅编译源码中的界面文案，不扫描 DOM，不翻译用户文件、命令输出或工作区名称。
const {parse} = require('@babel/parser')
const {readFileSync} = require('node:fs')
const esbuild = require('esbuild')
const words = require('./en.json')
function translate(path) {
  let code = readFileSync(path,'utf8')
  const edits = []
  function visit(node) {
    if (!node || typeof node !== 'object') return
    const {type, start, end} = node
    if (['JSXText','StringLiteral','TemplateElement','Identifier'].includes(type)) {
      const raw = type==='Identifier' ? node.name : type==='TemplateElement' ? node.value.raw : node.value
      const key = raw.trim()
      if (!/[\u3400-\u9fff]/.test(key)) return
      if (!Object.hasOwn(words,key)) throw Error(path+' lacks a translation for '+key)
      let value = raw.replace(key,()=>words[key])
      if(type==='StringLiteral'||type==='Identifier') value = JSON.stringify(value)
      if(type==='JSXText') value = value.replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;')
      edits.push({start,end,value})
      return
    }
    for (const key in node) if (!['loc','extra','comments'].includes(key)) visit(node[key])
  }
  visit(parse(code,{sourceType:'module',plugins:['jsx']}).program)
  for(const {start,end,value} of edits.sort((a,b)=>b.start-a.start)) code=code.slice(0,start)+value+code.slice(end)
  return code
}
esbuild.build({
  entryPoints:['console.jsx'],bundle:true,jsx:'automatic',minify:true,target:'es2022',
  loader:{'.css':'local-css'},outfile:process.argv[2]+'/console.en.js',
  plugins:[{name:'english',setup(build){
    build.onLoad({filter:/\.jsx$/},({path})=>({contents:translate(path),loader:'jsx'}))
  }}]
}).catch(()=>process.exitCode=1)
