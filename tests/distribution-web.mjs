// 使用实际构建的控制台和浏览器，拦截网关请求验证双语界面与请求契约；不操作生产缓存。
import assert from "node:assert/strict"
import {existsSync} from "node:fs"
import {resolve} from "node:path"
import {fileURLToPath} from "node:url"
import {chromium} from "playwright-core"

const dir=process.env.WEB_BUILD||fileURLToPath(new URL("../web/",import.meta.url))
const executablePath=[process.env.OPENSANDBOX_CHROME,"/usr/bin/chromium","/usr/bin/google-chrome",
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"].find(p=>p&&existsSync(p))
const browser=await chromium.launch({executablePath})
const errors=[]
const policy={p2p:true,uploads:false,uploadPercent:20,backgroundPercent:30,maxUploads:8,maxSources:4,
  cpuPercent:80,networkPercent:75,diskPercent:80,originFallback:true,crossZone:false,seeds:[]}
const image="a".repeat(64)
const node={id:"worker-a",pool:"local",zone:"a",mode:"ready",updated:Math.floor(Date.now()/1000),paused:false,effective:{...policy,reasons:[],usage:{cpu:12,network:13,disk:14}},
  stats:{packs:[{id:image,scope:"public",bytes:1024}],logicalBytes:8192,rawBytes:4096,uniqueBytes:3072,physicalBytes:1024,allocatedBytes:5120,windowHits:1,windowMisses:4,uploadsInFlight:3,downloadBytes:800,dragonflyBytes:400,uploadBps:128,downloadBps:512,images:[{scope:"public",image,bytes:1024,logicalBytes:2048,addedBytes:384,sharedBytes:640,cachedBytes:512,hotBytes:128,hotCachedBytes:96,mountMs:23,coldMs:4321,warmMs:17}],originBytes:300,verityBytes:140,peerBytes:100}}
const data={pools:[{id:"local",name:"Local",policy}],nodes:[node,{...node,id:"worker-b",stats:{...node.stats,images:[]}}],commands:[]}
const button=(p,name)=>p.getByRole("button",{name,exact:true})
try {
  for(const [role,locale] of [["admin","zh-CN"],["ops","en"],["viewer","en"]]){
    const page=await browser.newPage({locale,viewport:{width:1440,height:900}})
    page.setDefaultTimeout(5000)
    page.on("pageerror",e=>errors.push(e.message))
    await page.addInitScript(()=>sessionStorage.setItem("opensandbox.operations","test"))
    const writes=[]
    let reads=0,payload=data
    await page.route("**/*",r=>{
      const req=r.request(),path=new URL(req.url()).pathname
      if(path==="/admin/distribution")return r.fulfill({path:resolve(dir,"index.html")})
      if(/^\/assets\/(locale.js|console(.en)?.js|console.css)$/.test(path))return r.fulfill({path:resolve(dir,path.slice(8))})
      if(path==="/admin/api/me")return r.fulfill({json:{role,actor:"test"}})
      if(path==="/admin/api/distribution"){reads++;return r.fulfill({json:payload})}
      if(req.method()!=="GET"){
        writes.push([req.method(),path,req.postDataJSON()])
        if(req.postDataJSON().action==="clean")return r.fulfill({status:403,json:{message:"permission denied"}})
        return r.fulfill({json:{id:"test",status:"queued"}})
      }
      return r.abort()
    })
    await page.goto("https://console.test/admin/distribution")
    if(role==="viewer"){
      await page.locator("main button").first().waitFor()
      assert.equal(reads,0)
      assert.equal(await page.getByText("Image distribution").count(),0)
    }else{
      await button(page,node.id).waitFor()
      assert.equal(await page.getByRole("row").filter({hasText:node.id}).getByRole("cell",{name:"3",exact:true}).count(),1)
      const title=role==="admin"?"镜像分发":"Image distribution"
      await page.getByRole("link",{name:title,exact:true}).waitFor()
      await page.getByRole("heading",{name:title,exact:true}).waitFor()
      const main=page.locator("main")
      for(const value of ["25%","12.5%","20%","1 KiB/s","12% / 13% / 14%","10 KiB","800 B"])assert.ok((await main.innerText()).includes(value))
      assert.match(await main.innerText(),role==="admin"?/跨节点去重后的完整包 1 KiB/:/Unique complete packs across nodes 1 KiB/)
      if(role==="admin"){
        const metric=name=>main.locator("dl div").filter({has:page.getByText(name,{exact:true})}).locator("dd").innerText()
        assert.equal(await metric("节点内去重率"),"25%")
        assert.equal(await metric("已补全"),"2 KiB")
        const reload=async nodes=>{
          payload={...data,nodes}
          await button(page,"刷新").click()
          await button(page,nodes[0].id).waitFor()
        }
        // 零下载、完整预分配、缺少清单计数及过期报告不得造成虚假去重收益。
        const cold={...node,id:"cold",stats:{...node.stats,physicalBytes:0,uniqueBytes:4096,packs:[]}}
        await reload([cold])
        assert.equal(await metric("节点内去重率"),"0%")
        await reload([{...cold,id:"partial",stats:{...cold.stats,uniqueBytes:undefined,physicalBytes:64}}])
        assert.equal(await metric("节点内去重率"),"—")
        await reload([{...node,id:"expired",updated:1}])
        await page.getByText("数据过期",{exact:true}).waitFor()
        assert.equal(await metric("实际占盘"),"—")
        assert.doesNotMatch(await main.innerText(),/512 B\/s/)
        await reload(data.nodes)
        await button(page,"资源池策略").click()
        await button(page,"编辑策略").click()
        const dialog=page.getByRole("dialog")
        await dialog.getByLabel("并发来源上限").fill("6")
        await dialog.getByText(node.id).click()
        await button(dialog,"保存策略").click()
        await dialog.waitFor({state:"hidden"})
        assert.deepEqual(writes.shift(),["PUT","/admin/api/distribution/pools/local",{...policy,maxSources:6,seeds:[node.id]}])
        await button(page,"模板镜像").click()
        await button(page,"预热镜像").waitFor()
        assert.match(await page.locator("main").innerText(),/50%/)
        await page.setViewportSize({width:390,height:844})
        assert.ok(await main.evaluate(m=>m.scrollWidth<=m.clientWidth))
        assert.equal(await page.locator("main table span[title]").first().getAttribute("title"),image)
        for(const text of ["17 ms","23 ms","75%","384 B / 640 B","96 B / 128 B","不含首次命令"])assert.ok((await main.innerText()).includes(text))
        await button(page,"清理闲置缓存").click()
        assert.ok(await dialog.evaluate(d=>d.scrollWidth<=d.clientWidth))
        await button(dialog,"清理闲置缓存").click()
        await dialog.getByRole("alert").filter({hasText:"permission denied"}).waitFor()
        assert.deepEqual(writes.shift(),["POST","/admin/api/distribution/nodes/worker-a",{action:"clean",image,scope:"public"}])
        await button(dialog,"取消").click()
        await button(page,"预热镜像").click()
        await button(dialog,"预热镜像").click()
        await dialog.waitFor({state:"hidden"})
        assert.deepEqual(writes.shift(),["POST","/admin/api/distribution/nodes/worker-a",{action:"preheat",image,scope:"public"}])
      }else{
        await button(page,"Template images").click()
        assert.equal(await button(page,"Preheat image").count(),0)
        await button(page,"Pool policies").click()
        await button(page,"View policy").click()
        assert.equal(await page.getByRole("dialog").locator("input").count(),0)
      }
    }
    assert.deepEqual(writes,[])
    await page.close()
  }
  console.log("distribution console passed (Chrome, mocked gateway)")
  // 用空的临时资源池验证页面真实写入，避免将默认池的自动发现覆盖成静态策略。
  if(process.argv.includes("--live")){
    assert.match(process.env.OPENSANDBOX_NAMESPACE||"",/^opensandbox_test_[a-f0-9]{12}$/)
    const {client,root}=await import("./runtime.mjs")
    const admin=await client("admin")
    let id
    try {
      id=(await admin.ui("pools",{kind:"gvisor",name:"distribute-"+crypto.randomUUID()})).id
      const {pools}=await admin.ui("distribution")
      const original=pools.find(p=>p.id===id).policy
      const page=await browser.newPage({locale:"en"})
      page.on("pageerror",e=>errors.push(e.message))
      await page.route("**/*",r=>new URL(r.request().url()).origin===root?r.continue():r.abort())
      await page.addInitScript(session=>sessionStorage.setItem("opensandbox.operations",session),admin.login["x-opensandbox-session"])
      await page.goto(root+"/admin/distribution")
      await button(page,"Pool policies").click()
      await page.getByRole("combobox").first().selectOption(id)
      await button(page,"Edit policy").click()
      const dialog=page.getByRole("dialog")
      const field=dialog.getByLabel("Concurrent sources")
      assert.equal(Number(await field.inputValue()),original.maxSources)
      const maxSources=original.maxSources===6 ? 5 : 6
      await field.fill(String(maxSources))
      await button(page,"Save policy").click()
      await dialog.waitFor({state:"hidden"})
      const saved=(await admin.ui("distribution")).pools.find(p=>p.id===id).policy
      assert.deepEqual(saved,{...original,maxSources})
      await page.close()
      console.log("distribution console passed (live admin policy)")
    }finally{
      try{if(id)await admin.ui("pools/"+id,{reason:"分发策略验收结束"},"DELETE")}
      finally{await admin.logout()}
    }
  }
  assert.deepEqual(errors,[])
}finally{await browser.close()}
