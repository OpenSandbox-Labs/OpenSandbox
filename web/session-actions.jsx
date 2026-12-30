import { useState } from "react"
import { api, useApp, useData, line, section, desc, mb, bytes, Editor, Modal, Text, Toggle, Select, Btn,
  Status, CopyText, ErrorLine, Link, Facts, blobSave } from "./ui"
import { decodeFile } from "./filetools"

const title = row => row.metadata?.name || row.sandboxID

export const volumeTypes={local:"本地",shared:"共享"}
export const volumeOption=v=>[v.id,[v.name,volumeTypes[v.type||"local"],mb(v.sizeMB),v.readOnly&&"只读"].filter(Boolean).join(" · ")]
// 同池共享卷可跨节点。节点归属未对租户公开时由服务端校验本地卷。
export function mountable(v,pool,node){
  return v.status==="ready"&&!v.mountBlocked&&(!pool||v.pool===pool)&&
    (v.type==="shared"||!node||!v.node||v.node===node)&&!(v.shareable===false&&(v.activeInstances??v.instances)>0)
}

export function AttachVolume({row,close}) {
  const source = useData("volumes")
  const {notify}=useApp()
  const mounted = row.volumeMounts
  const choices = (source.data||[]).filter(v=>mountable(v,row.pool,row.node) && !mounted.some(m=>m.id===v.id))
  const defaultPath = id => {
    const volume=choices.find(v=>v.id===id)
    return volume?"/mnt/live/"+volume.name:""
  }
  async function attach(v) {
    // 按打开弹窗时的资源版本提交。若挂载关系已变，保留表单并交给服务端返回冲突。
    await api("/sandboxes/"+row.sandboxID+"/volume-mounts",{
      name:v.name,path:v.path,readOnly:v.readOnly,
      ...(v.subPath&&{subPath:v.subPath}),expectedRevision:row.revision,
    })
  }
  return <Editor title="挂载存储卷" close={close} confirm="挂载" message={false}
    initial={{name:"",path:"",subPath:"",readOnly:false}} save={attach}
    disabled={v=>!choices.some(c=>c.id===v.name)} done={(_,v)=>notify("已挂载到 "+v.path)}>
    {(v,f,patch)=><>
      <p className={desc}>{title(row)} · 已挂载 {mounted.length} / 5</p>
      <ErrorLine error={source.error}/>
      {source.data&&!choices.length?<p>当前资源池没有可追加的存储卷。</p>:<>
        <Select label="存储卷" required value={v.name} options={[["","选择存储卷"],...choices.map(volumeOption)]}
          onChange={name=>patch({name,readOnly:!!choices.find(c=>c.id===name)?.readOnly,
            path:!v.path||v.path===defaultPath(v.name)?defaultPath(name):v.path})}/>
        <Text label="卷内子目录" placeholder="留空挂载整个卷" maxLength={240} {...f("subPath")}/>
        <Text label="挂载路径" required maxLength={80} placeholder="/mnt/live/data" pattern={"/mnt/live/[A-Za-z0-9_\\-]+"}
          hint="在 /mnt/live/ 下使用单级目录，支持字母、数字、下划线和连字符。" {...f("path")}/>
        <Toggle {...f("readOnly")} disabled={choices.find(c=>c.id===v.name)?.readOnly}>只读挂载</Toggle>
      </>}
    </>}
  </Editor>
}

export function Mounts({row,active}) {
  const {open}=useApp()
  const mounts=row.volumeMounts
  const volumes=useData(mounts.length?"volumes":null)
  function detach(m) {
    open(close=><Editor title="卸载存储卷" close={close} confirm="卸载" danger message="存储卷已卸载"
      save={()=>api("/sandboxes/"+row.sandboxID+"/volume-mounts",{
        action:"detach",name:m.id,path:m.path,expectedRevision:row.revision,
      })}>
      <p>从 {title(row)} 卸载 <code>{m.path}</code>。卷内文件会保留。</p>
    </Editor>)
  }
  return <div className="space-y-2">
    {!mounts.length&&<p>未挂载</p>}
    {mounts.map(m=><div key={m.id}>
      <div className={line}>
        <code>{m.path}</code> · {m.readOnly?"只读":"读写"}
        {active&&m.path.startsWith("/mnt/live/")&&<Link onClick={()=>detach(m)}>卸载</Link>}
      </div>
      <p className={desc}>{volumes.data?.find(v=>v.id===m.id)?.name||m.id}{m.subPath&&" / "+m.subPath}</p>
    </div>)}
    {active&&mounts.length<5&&<Btn size="sm" onClick={()=>open(close=><AttachVolume row={row} close={close}/>)}>挂载存储卷</Btn>}
  </div>
}

const results={succeeded:"已完成",failed:"执行失败",timeout:"执行超时",output_limit:"输出超限"}
const causes={exit:"程序退出",signal:"收到终止信号",timeout:"超过执行时限",output_limit:"超过输出上限",unknown:"退出原因未知"}
function TaskResult({row,result:r,close}) {
  const [error,fail]=useState()
  async function download(file) {
    fail(null)
    try {
      const out=await api("sandboxes/"+row.sandboxID+"/tool",{type:"read",path:file.parentPath})
      const data=decodeFile(out.data)
      // 回执指向可继续编辑的父工作盘。文件被改写时不能把新内容当成当次产物下载。
      const hash=new Uint8Array(await crypto.subtle.digest("SHA-256",data))
      if(Array.from(hash,b=>b.toString(16).padStart(2,"0")).join("")!==file.sha256)
        throw new Error("产物已变化，请在文件管理中查看当前版本")
      blobSave(file.path.split("/").pop(),data)
    }catch(e){fail(e)}
  }
  return <Modal title="子任务结果" close={close} width="lg">
    <div className={line}>
      <Status value={r.status==="succeeded"?"success":"failed"}>{results[r.status]||"结果未知"}</Status>
      <span>{causes[r.exitCause]||"退出原因未知"} · 退出码 {r.exitCode??"未知"}</span>
      <span className={r.reclaimed?desc:"text-danger"}>{r.reclaimed?"子沙箱已回收":"子沙箱待回收"}</span>
    </div>
    <Facts entries={{父实例:title(row),子任务:<CopyText text={r.taskId} code/>,子沙箱:<CopyText text={r.childId} code/>}}/>
    {[[r.stdout,"标准输出"],[r.stderr,"错误输出"]].map(([text,label])=>text&&<div key={label} className="space-y-2">
      <div className={line}><h3 className="font-medium">{label}</h3><CopyText compact text={text}/></div>
      <pre className="max-h-48 overflow-auto whitespace-pre-wrap wrap-anywhere rounded-xl bg-surface-secondary p-3">{text}</pre>
    </div>)}
    {r.truncated&&<p className="text-danger">输出已截断</p>}
    {!!r.artifacts.length&&<div className="space-y-2">
      <h3 className="font-medium">已回传到父实例</h3>
      {r.artifacts.map(file=><div key={file.path} className="space-y-1 py-2 border-t border-subtle">
        <div className={line}><CopyText text={file.parentPath} code/><span className={desc}>{bytes(file.size)}</span>
          <Link onClick={()=>download(file)}>下载</Link>
        </div>
        <div className={desc}>SHA-256 <CopyText text={file.sha256} code/></div>
      </div>)}
      <ErrorLine error={error}/>
    </div>}
  </Modal>
}

const lines = value => value.split(/\r?\n/).filter(s=>s!=="")
export function Subtask({row,close}) {
  const {open}=useApp()
  // 参数不经 shell 拆分。为子沙箱冷启动、执行和回收留足时间，超时不自动重放命令。
  const submit = v => api("sandboxes/"+row.sandboxID+"/subtasks",{
    argv:[v.command,...lines(v.args)],inputs:lines(v.inputs),outputs:lines(v.outputs),timeoutSeconds:+v.timeout,
  },"POST",{},AbortSignal.timeout(300_000))
  return <Editor close={close} title="运行子任务" confirm="运行" message={false} width="lg"
    initial={{command:"",args:"",inputs:"",outputs:"",timeout:15}} save={submit}
    done={result=>open(end=><TaskResult row={row} result={result} close={end}/>)}>
    {(v,f,_,busy)=><>
      <p role="status" className={desc}>{busy?"正在执行子任务，含启动和回收最长等待 5 分钟。":title(row)+" · 在独立沙箱中运行，只交接下方指定的文件。"}</p>
      <fieldset disabled={busy} className={section}>
        <Text label="可执行程序" required placeholder="node" {...f("command")}/>
        <Text label="执行时限（秒）" type="number" min={1} max={30} required {...f("timeout")}/>
        <Text label="启动参数（每行一个）" wide multiline={2} spellCheck={false} placeholder="run.mjs" {...f("args")}/>
        <Text label="输入文件" multiline={4} spellCheck={false} placeholder={"run.mjs\ninput.json"} {...f("inputs")}/>
        <Text label="取回文件" multiline={4} spellCheck={false} placeholder="result.json" {...f("outputs")}/>
        <p className={desc+" sm:col-span-2"}>路径相对 /home/user，每行一个。输入、取回各限 8 个文件和 1 MiB。仅执行成功时取回。</p>
      </fieldset>
    </>}
  </Editor>
}
