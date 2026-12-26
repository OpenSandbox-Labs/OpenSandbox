import {useState} from "react"
import {useApp,useData,api,line,section,desc,bytes,date,query,Data,Editor,Modal,Table,CopyText,Status,Facts,Btn,Link,Text,Select,Toggle,Tabs,useRemove} from "./ui"
import {Shape,shape} from "./instances"

const path="template-imports"
const stages={
  uploading:"上传中",aborted:"已取消上传",timeout:"执行超时",queued:"排队中",resolve:"解析镜像",pull:"拉取镜像",archive:"读取归档",scan:"安全扫描",inject:"安装运行环境",
  distribute:"分发镜像",trial:"试运行",initialize:"初始化",published:"已发布",unchanged:"镜像未变化",failed:"失败",ready:"就绪"
}
const stage=s=>stages[s]||s
const local=r=>r.image==="docker-save"
const badge=r=><Status value={r.status}>{r.status==="building"?stage(r.stage):stage(r.status)}</Status>

function Credentials({hosts,rows}){
  const {open}=useApp(),remove=useRemove()
  const add=()=>open(close=><Editor title="添加凭证" close={close} confirm="保存" initial={{registry:hosts[0]}}
    save={v=>api(path+"/credentials",v)}>
    {(v,f)=><>
      <Text label="凭证名称" required maxLength={48} {...f("name")}/>
      <Select label="镜像仓库" options={hosts} {...f("registry")}/>
      <Text label="用户名" required maxLength={256} autoComplete="off" {...f("username")}/>
      <Text label="密码或访问令牌" type="password" required maxLength={8192} autoComplete="new-password" {...f("password")}/>
    </>}
  </Editor>)
  return <>
    <Btn primary disabled={!hosts.length} onClick={add}>添加凭证</Btn>
    <Table rows={rows} empty="暂无仓库凭证" columns={[
      ["凭证名称","name"],["镜像仓库","registry"],
      ["操作",r=><Link danger onClick={()=>remove(path+"/credentials",r,"仓库凭证","依赖此凭证的自动更新将无法拉取镜像。")}>删除</Link>]
    ]}/>
  </>
}

async function uploadParts(file,params,signal,progress){
  const base=path+"/uploads"
  const {id,partSize,urls}=await api(base,{...params,size:file.size})
  const target=base+"/"+id
  const etags=[]
  try{
    for(const [i,url] of urls.entries()){
      // 预签名 URL 自带授权，绝不通过 api() 附带控制台会话或工作区请求头。
      const part=file.slice(i*partSize,(i+1)*partSize)
      const res=await fetch(url,{method:"PUT",body:part,credentials:"omit",referrerPolicy:"no-referrer",signal,redirect:"error"})
      const tag=res.headers.get("ETag")
      if(!res.ok||!tag)throw new Error("分片上传失败，请检查对象存储跨域配置和 ETag 响应头")
      etags.push(tag)
      progress(i*partSize+part.size)
    }
    signal.throwIfAborted()
    return await api(target+"/complete",{etags})
  }catch(error){
    await api(target,null,"DELETE")
    if(signal.aborted)throw new Error("上传已取消")
    throw error
  }
}

function ImportForm({close,hosts,credentials,multipart,policy}){
  const {open}=useApp()
  const [upload,setUpload]=useState()
  const limit=multipart?policy.uploadGiB*1024**3:256*1024**2
  const initial={mode:hosts.length?"registry":"archive",cpuCount:1,memoryMB:512,diskSizeMB:1024,prewarm:0}
  async function save(v){
    const params={name:v.name,...shape(v),prewarm:+v.prewarm,snapshot:!!v.snapshot}
    if(v.mode==="archive"){
      // 上传只在 URL 中传递非敏感规格。请求体直接发送文件，不序列化成 JSON。
      if(!v.file?.size||v.file.size>limit)throw new Error("请选择非空归档，大小上限为 "+bytes(limit))
      if(multipart){
        const controller=new AbortController()
        const progress=sent=>setUpload({controller,sent,total:v.file.size})
        progress(0)
        try{return await uploadParts(v.file,params,controller.signal,progress)}
        finally{setUpload(null)}
      }
      return api(path+"/upload?"+query(params),v.file)
    }
    return api(path,{...params,image:v.image.trim(),credentialID:v.credentialID||undefined,
      initCommand:v.initCommand,startCommand:v.startCommand,readyCommand:v.readyCommand,autoUpdate:!!v.autoUpdate&&!v.image.includes("@")})
  }
  return <Editor title="导入镜像" width="lg" {...{close,initial,save}} confirm="创建模板" message={false}
    done={job=>open(close=><Details id={job.id} close={close}/>)}>
    {(v,f,patch)=>upload?<div className={line}>
      <progress value={upload.sent} max={upload.total}/>
      <span role="status">{bytes(upload.sent)} / {bytes(upload.total)}</span>
      {upload.sent<upload.total&&<Btn onClick={()=>upload.controller.abort()}>取消上传</Btn>}
    </div>:<>
      {hosts.length>0&&<Tabs value={v.mode} onChange={mode=>patch({mode,file:null})} options={{registry:"镜像仓库",archive:"本地归档"}}/>}
      <Text label="模板名称" required maxLength={48} placeholder="my-python-agent" {...f("name")}/>
      {v.mode==="registry"?<>
        <Text label="镜像地址" required maxLength={512} placeholder="python:3.12-slim" hint={hosts.join(" · ")} {...f("image")}/>
        <Select label="仓库凭证" options={[["","公开镜像"],...credentials.map(c=>[c.id,c.name+" · "+c.registry])]} {...f("credentialID")}/>
      </>:<label className="grid gap-2">
        <span className="font-medium">Docker save 归档</span>
        <input type="file" required onChange={e=>patch({file:e.target.files[0]})} className="file:border file:border-default file:rounded-lg file:px-3 file:py-2 file:mr-3 file:cursor-pointer"/>
        <span className={desc}>仅限单镜像 tar 文件，最大 {bytes(limit)}</span>
      </label>}
      <Shape f={f}/>
      {v.mode==="registry"&&<div className={section}>
        <Text label="初始化命令" multiline={2} maxLength={4096} {...f("initCommand")}/>
        <Text label="启动命令" multiline={2} maxLength={4096} placeholder="选填，每次启动时运行" {...f("startCommand")}/>
        <Text label="就绪检查" multiline={2} maxLength={4096} {...f("readyCommand")}/>
      </div>}
      <div className={section}>
        <Text label="预热实例数" type="number" min={0} max={2} required {...f("prewarm")}/>
        <div className="grid content-center gap-2">
          <Toggle {...f("snapshot")}>创建初始化快照</Toggle>
          {v.mode==="registry"&&!v.image?.includes("@")&&<Toggle {...f("autoUpdate")}>标签变化时自动重建</Toggle>}
        </div>
      </div>
    </>}
  </Editor>
}

function Memory({id}){
  const source=useData(path+"/"+id+"/memory",10)
  return <section className="space-y-2">
    <h3 className="font-semibold">文件映射共享</h3>
    <Data source={source}>{m=><>
      <Facts entries={{已采样实例:m.sampled+" / "+m.instances,"RSS":bytes(m.rssBytes),"PSS":bytes(m.pssBytes),共享页:bytes(m.sharedBytes),
        分摊节省比例:m.sharedRatio==null?"—":(100*m.sharedRatio).toFixed(1)+"%"}}/>
      <p className={desc}>仅采样每个实例最大的文件映射地址空间，不代表整个实例的内存。</p>
    </>}</Data>
  </section>
}

function Details({id,close}){
  const {open}=useApp()
  const target=path+"/"+id
  const source=useData(target,4)
  const action=(op,title,hint)=>open(close=><Editor {...{title,close}} width="sm" confirm={title} save={()=>api(target+"/"+op,{})}><p>{hint}</p></Editor>)
  return <Modal title="导入详情" width="lg" close={close}>
    <Data source={source}>{r=><>
      <div className={line}><strong>{r.name}</strong>{badge(r)}
        {r.status==="failed"&&<Btn onClick={()=>action("retry","重试","重新执行本次导入？")}>重试</Btn>}
        {r.status==="ready"&&!local(r)&&!r.image.includes("@")&&<Btn onClick={()=>action("check","检查更新","镜像变化时将重新构建并发布模板。")}>检查更新</Btn>}
        {r.autoUpdate&&<Btn onClick={()=>action("stop","停止自动更新","现有模板和实例不会受到影响。")}>停止自动更新</Btn>}
      </div>
      {r.error&&<p role="alert" className="text-danger wrap-anywhere">{stage(r.error)}</p>}
      <Facts entries={{镜像:local(r)?"Docker save":r.image,提交时间:date(r.createdAt),任务ID:<CopyText code text={id}/>,
        源摘要:r.sourceDigest?<CopyText code text={r.sourceDigest}/>:undefined,
        镜像摘要:r.imageDigest?<CopyText code text={r.imageDigest}/>:undefined,
        模板ID:r.templateID?<CopyText code text={r.templateID}/>:undefined,
        快照ID:r.snapshotID?<CopyText code text={r.snapshotID}/>:undefined}}/>
      <div className="space-y-2">
        <h3 className="font-semibold">导入日志</h3>
        <div className="bg-surface-secondary rounded-lg p-3 leading-6 wrap-anywhere">{r.logs?.map(stage).join(" → ")}</div>
      </div>
      {r.status==="ready"&&r.templateID&&<Memory id={id}/>}
    </>}</Data>
  </Modal>
}

export function Registry({close}){
  const {open}=useApp()
  const source=useData(path,5)
  const [tab,setTab]=useState("jobs")
  return <Modal title="Docker 镜像" close={close} width="lg">
    <Tabs value={tab} onChange={setTab} options={{jobs:"导入记录",credentials:"仓库凭证"}}/>
    <Data source={source}>{({jobs,credentials,enabled,registries,policy,multipart})=><>
      {!enabled&&<p>当前工作区未启用镜像导入或暂无可用节点。</p>}
      {tab==="credentials"?<Credentials hosts={registries} rows={credentials}/>:<>
        <Btn primary disabled={!enabled} onClick={()=>open(close=><ImportForm close={close} hosts={registries} {...{credentials,multipart,policy}}/>)}>导入镜像</Btn>
        <Table rows={jobs} empty="暂无导入记录" columns={[
          ["模板名称",r=><Link onClick={()=>open(close=><Details close={close} id={r.id}/>)}>{r.name}</Link>],
          ["镜像",r=><span className="block max-w-64 truncate" title={r.image}>{local(r)?"Docker save":r.image}</span>],
          ["状态",badge],["提交时间",r=>date(r.createdAt)]
        ]}/>
      </>}
    </>}</Data>
  </Modal>
}
