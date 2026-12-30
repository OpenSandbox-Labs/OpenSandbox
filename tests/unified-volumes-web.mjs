// 真实浏览器加载本地双语产物，拦截网关核验创建请求，测试过程不申请实际存储。
import {chromium} from "playwright-core"
import assert from "node:assert/strict"
import {existsSync} from "node:fs"
import {resolve} from "node:path"
import {fileURLToPath} from "node:url"

const dir=process.env.WEB_BUILD||fileURLToPath(new URL("../web/",import.meta.url))
const executablePath=[process.env.OPENSANDBOX_CHROME,"/usr/bin/chromium","/usr/bin/google-chrome",
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"].find(p=>p&&existsSync(p))
const browser=await chromium.launch({executablePath})
const pools=["east","west"].map(id=>({id,name:id,available:true}))
const me={email:"test@example.com",team:"team",teams:[{id:"team",role:"owner",name:"Test"}],account:{id:"test"},access:"owner",pools}
const volume=(id,extra={})=>({id,name:id,type:"local",pool:"east",sizeMB:128,status:"ready",instances:0,...extra})
const extras=["one","two","three","four"].map(id=>volume(id,{readOnly:true,node:"n2"}))
const volumes=[...extras,volume("local",{node:"n2"}),volume("shared",{type:"shared",node:"n2",instances:2}),volume("readonly",{readOnly:true}),
  volume("busy",{shareable:false,instances:1}),volume("blocked",{mountBlocked:true}),volume("remote",{pool:"west",type:"shared"})]
const sandboxes=[{sandboxID:"live",state:"running",pool:"east",node:"n1",revision:7,keepWorkspace:true,lifecycle:{},volumeMounts:[],templateID:"base",templateName:"Base"}]
const button=(p,name)=>p.getByRole("button",{name,exact:true})
const errors=[]
try{
  for(const locale of ["zh-CN","en"]){
    const p=await browser.newPage({locale,viewport:{width:1440,height:900}})
    p.on("pageerror",e=>errors.push(e.message))
    p.setDefaultTimeout(4000)
    await p.addInitScript(()=>sessionStorage.setItem("opensandbox.tenant","test"))
    const writes=[]
    await p.route("**/*",route=>{
      const req=route.request(),path=new URL(req.url()).pathname
      if(path.startsWith("/sandbox/"))return route.fulfill({path:resolve(dir,"index.html")})
      if(/^\/assets\/(locale\.js|console(\.en)?\.js|console\.css)$/.test(path))return route.fulfill({path:resolve(dir,path.slice(8))})
      if(req.method()==="POST"){
        writes.push([path,req.postDataJSON()])
        return route.fulfill({json:{sandboxID:"result"}})
      }
      if(path.startsWith("/console/"))return route.fulfill({json:({me,volumes,sandboxes})[path.slice(9)]||[]})
      return route.abort()
    })
    const zh=locale==="zh-CN",dialog=p.getByRole("dialog")
    const submit=async label=>{
      await button(dialog,label).click()
      await dialog.waitFor({state:"hidden"})
      return writes.shift()
    }
    await p.goto("https://console.test/sandbox/volumes")
    const create=zh?"创建存储卷":"Create volume"
    for(const type of ["local","shared"]){
      await button(p,create).click()
      await dialog.getByLabel(zh?"卷名称":"Volume name").fill("testvol")
      const storage=dialog.getByLabel(zh?"卷类型":"Volume type")
      assert.equal(await storage.inputValue(),"local")
      if(type==="shared"){
        await storage.selectOption(type)
        await dialog.getByText(zh?"允许多沙箱同时挂载":"Allow simultaneous mounts by multiple sandboxes").click()
        await dialog.getByText(zh?"仅允许只读挂载":"Allow read-only mounts only").click()
      }
      assert.deepEqual(await submit(create),["/console/volumes",{type,sizeMB:128,poolID:"",name:"testvol",readOnly:type==="shared",shareable:type==="local"}])
    }
    await p.goto("https://console.test/sandbox/instances")
    const sandbox=zh?"创建沙箱":"Create sandbox"
    for(const mode of ["default","keep","existing","readonly"]){
      await button(p,sandbox).click()
      const home=dialog.getByLabel(/\/home\/user/)
      await dialog.getByLabel(zh?"资源池":"Resource pools").selectOption("east")
      await home.locator('option[value="shared"]').waitFor({state:"attached"})
      assert.deepEqual(await home.locator("option").evaluateAll(os=>os.map(o=>o.value)),["","local","shared"])
      if(mode==="keep")await dialog.getByText(zh?"随实例释放工作盘":"Delete workspace on termination").click()
      if(mode==="existing"){
        await home.selectOption("shared")
        await dialog.getByLabel(zh?"资源池":"Resource pools").selectOption("west")
        assert.equal(await home.inputValue(),"")
        await dialog.getByLabel(zh?"资源池":"Resource pools").selectOption("east")
        await home.selectOption("shared")
        const add=button(dialog,zh?"挂载卷":"Mount volume")
        for(const [index,vol] of extras.entries()){
          await add.click()
          const mount=dialog.getByRole("combobox",{name:zh?"存储卷":"Storage volumes",exact:true}).nth(index)
          assert.equal(await mount.locator('option[value="shared"]').count(),0)
          await mount.selectOption(vol.id)
          await dialog.getByPlaceholder("/mnt/data").nth(index).fill("/mnt/"+vol.id)
        }
        assert.ok(await add.isDisabled())
      }
      if(mode==="readonly"){
        await button(dialog,zh?"挂载卷":"Mount volume").click()
        const mount=dialog.getByRole("combobox",{name:zh?"存储卷":"Storage volumes",exact:true})
        await mount.selectOption("readonly")
        const path=dialog.getByPlaceholder("/mnt/data")
        await path.fill("/home/user")
        assert.equal(await path.evaluate(e=>e.validity.patternMismatch),true)
        await path.fill("/mnt/data")
      }
      const [path,body]=await submit(sandbox)
      assert.equal(path,"/sandboxes")
      assert.equal(body.keepWorkspace,mode==="keep"?true:undefined)
      assert.deepEqual(body.volumeMounts,mode==="readonly"?[{name:"readonly",path:"/mnt/data",readOnly:true}]:
        mode==="existing"?[...extras.map(v=>({name:v.id,path:"/mnt/"+v.id,readOnly:true})),{name:"shared",path:"/home/user",readOnly:false}]:undefined)
    }
    await button(p,(zh?"更多操作":"More actions")+" live").click()
    await p.getByRole("menuitem",{name:zh?"释放":"Release",exact:true}).click()
    await dialog.getByText("workspace-live",{exact:true}).waitFor()
    assert.match(await dialog.innerText(),zh?/仅能挂载到一个沙箱/:/one sandbox at a time/)
    await button(dialog,zh?"取消":"Cancel").click()
    await button(p,(zh?"更多操作":"More actions")+" live").click()
    await p.getByRole("menuitem",{name:zh?"挂载存储卷":"Mount storage volume"}).click()
    const hot=dialog.getByRole("combobox")
    await hot.locator('option[value="shared"]').waitFor({state:"attached"})
    assert.deepEqual(await hot.locator("option").evaluateAll(os=>os.map(o=>o.value)),["","shared","readonly"])
    await hot.selectOption("shared")
    const target=dialog.getByPlaceholder("/mnt/live/data")
    await target.fill("/home/user")
    assert.equal(await target.evaluate(e=>e.validity.patternMismatch),true)
    await p.goto("https://console.test/sandbox/templates")
    await button(p,zh?"创建模板":"Create template").click()
    await button(dialog,zh?"挂载卷":"Mount volume").click()
    assert.equal(await dialog.getByLabel(/\/home\/user/).count(),0)
    const templatePath=dialog.getByPlaceholder("/mnt/data")
    await templatePath.fill("/home/user")
    assert.equal(await templatePath.evaluate(e=>e.validity.patternMismatch),true)
    assert.deepEqual(writes,[])
    await p.close()
  }
  assert.deepEqual(errors,[])
  console.log("Unified volumes passed (Chrome, mocked gateway, zh-CN/en)")
}finally{await browser.close()}
