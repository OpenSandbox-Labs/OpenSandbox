import { useEffect, useRef, useState } from "react"
import { Terminal } from "@xterm/xterm"
import { FitAddon } from "@xterm/addon-fit"
import { Plus } from "@openai/apps-sdk-ui/components/Icon"
import { api, useApp, useData, Btn, Link, Refresh, Editor, Select, ErrorLine, Table, Text, line, desc, Empty, CopyText } from "./ui"

const decode = s => Uint8Array.from(atob(s || ""), c => c.charCodeAt(0))
const encode = s => btoa(String.fromCharCode(...new TextEncoder().encode(s)))

// 从进程绝对偏移恢复，任何客户端重连都不会消费其他读者的日志。
function useOutput(path, pid, sink, stopped) {
  const [error, fail] = useState()
  const [exit, finish] = useState()
  const [lost, mark] = useState(false)
  useEffect(() => {
    let alive = true, timer, out = 0, err = 0
    async function pull() {
      try {
        const data = await api(path+"/"+pid+"/logs?stdoutOffset="+out+"&stderrOffset="+err)
        if (!alive) return
        if (data.truncated) mark(true)
        if (data.stdout) sink(decode(data.stdout), false)
        if (data.stderr) sink(decode(data.stderr), true)
        if (!data.running) { finish(data.exitCode); stopped(); return }
        const more = data.nextStdout - out >= 131072
        out = data.nextStdout
        err = data.nextStderr
        timer = setTimeout(pull,more ? 0 : data.stdout || data.stderr ? 90 : 250)
      } catch (e) { if (alive) fail(e) }
    }
    pull()
    return () => { alive=false; clearTimeout(timer) }
  }, [path,pid])
  return { error, exit, lost }
}

function Session({ pid, path, tool, stopped }) {
  const shell=useRef()
  const screen=useRef()
  const [sendError, fail]=useState()
  const [size, setSize]=useState("")
  const {error,exit,lost}=useOutput(path,pid,data=>shell.current?.write(data),stopped)
  useEffect(()=>{
    const x=new Terminal({
      fontFamily:"Menlo, 'Cascadia Mono', 'DejaVu Sans Mono', monospace", fontSize:14,
      lineHeight:1.2, cursorBlink:true, scrollback:2500, allowProposedApi:false,
      theme:{background:"#18191c",foreground:"#f4f4f5",cursor:"#fafafa",selectionBackground:"#495268"}
    })
    const fit=new FitAddon()
    x.loadAddon(fit)
    x.open(screen.current)
    x.textarea?.setAttribute("aria-label","沙箱交互终端")
    shell.current=x
    // 按键按顺序提交。遇到网络超时中止后续输入，避免重放半截命令。
    let alive=true, pending="", delay, chain=Promise.resolve(), failed=false
    function send(payload) {
      chain = chain.then(async()=>{
        if(alive && !failed) await tool({...payload,pid})
      }).catch(e=>{failed=true;if(alive) fail(e)})
    }
    x.onData(s=>{
      pending+=s
      if(delay) return
      delay=setTimeout(()=>{
        for (let i=0;i<pending.length;i+=4096) send({type:"input",data:encode(pending.slice(i,i+4096))})
        pending=""; delay=null
      },16)
    })
    x.onResize(({rows,cols})=>{
      setSize(cols+" × "+rows)
      send({type:"resize_pty",rows,cols})
    })
    const observer=new ResizeObserver(()=>{if(screen.current?.clientWidth) fit.fit()})
    observer.observe(screen.current)
    fit.fit()
    x.focus()
    return ()=>{alive=false; clearTimeout(delay); observer.disconnect(); x.dispose(); shell.current=null}
  },[pid])
  useEffect(()=>{if(shell.current) shell.current.options.disableStdin=exit!=null||!!error||!!sendError},[exit,error,sendError])
  return <>
    <div className="p-3 rounded-xl bg-[#18191c]">
      <div ref={screen} className="w-full h-[min(50dvh,480px)]" />
    </div>
    <div className={"flex flex-wrap justify-between gap-2 "+desc}>
      <span>{exit==null?"PID "+pid:"退出码 "+exit}{lost?" · 仅保留最近的 512 KiB":""}</span>
      <span>{size}</span>
    </div>
    <ErrorLine error={sendError||error}/>
  </>
}

function Logs({path,pid,stopped}) {
  const [logs,append]=useState("")
  const {error,exit,lost}=useOutput(path,pid,(data,err)=>{
    const text=new TextDecoder().decode(data)
    append(prior=>prior+(err?"\n[stderr] ":"")+text)
  },stopped)
  return <div className="space-y-2">
    <div className={line}><h3 className="font-semibold">PID {pid}</h3>
      <span className={desc}>{exit==null?"运行中":"退出码 "+exit}{lost?" · 输出已截断":""}</span>
      <CopyText text={logs} compact/></div>
    <pre className="rounded-lg p-3 bg-surface-secondary max-h-48 whitespace-pre-wrap wrap-anywhere overflow-auto" aria-live="polite">{logs||"等待输出…"}</pre>
    <ErrorLine error={error}/>
  </div>
}
export function Processes({sid, tool, terminal=false}) {
  const path="/sandboxes/"+sid+"/commands"
  const {open}=useApp()
  const src=useData(path,8)
  const [pid,connect]=useState()
  const [error,fail]=useState()
  const [busy,wait]=useState(false)
  const [command,set]=useState("")
  const records=src.data?.processes||[]
  const list=records.filter(p=>p.pty===terminal)
  const terminals=list.filter(p=>p.running || p.pid===pid)
  async function launch(e){
    e.preventDefault()
    if(busy)return
    wait(true);fail(null)
    try{
      const p=await tool(terminal?{type:"terminal",rows:26,cols:90}:{type:"background",code:command})
      connect(p.pid);set("");src.reload()
    } catch(e){fail(e)}finally{wait(false)}
  }
  function stop(id){
    open(close=><Editor title={terminal?"结束终端":"终止进程"} close={close} danger confirm="结束" save={()=>tool({type:"signal",pid:id})} done={()=>{if(pid===id)connect(null);src.reload()}}>
      <p>确认结束 PID {id}？该进程中尚未写入文件的状态将丢失。</p>
    </Editor>)
  }
  return <div className="space-y-4">
    {terminal?<div className={line}>
      <Select aria-label="连接到终端" value={pid||""} onChange={v=>connect(+v)}
        options={[["","选择已有终端",true],...terminals.map(p=>[p.pid,"PID "+p.pid+(p.running?"":" · 已结束")])]}/>
      <Refresh onClick={src.reload}/>
      <div className="flex-1"/>
      {pid&&<Btn quiet onClick={()=>connect(null)}>断开</Btn>}
      {pid&&terminals.some(p=>p.pid===pid&&p.running)&&<Btn danger quiet onClick={()=>stop(pid)}>结束终端</Btn>}
      <Btn primary disabled={busy} loading={busy} onClick={launch}><Plus/>新建终端</Btn>
    </div>:<form className="flex items-end gap-3" onSubmit={launch}>
      <div className="flex-1"><Text label="后台命令" required placeholder="例如 npm test" value={command} onChange={set}/></div>
      <Btn primary type="submit" disabled={busy||!command.trim()} loading={busy}>后台运行</Btn>
      <Refresh onClick={src.reload}/>
    </form>}
    <ErrorLine error={error||src.error}/>
    {terminal ? pid ? <Session key={pid} {...{pid,path,tool,stopped:src.reload}}/> :
      <Empty>{terminals.length?"选择终端继续上次工作":"暂无运行中的终端"}</Empty> : <>
      {pid&&<Logs key={pid} {...{path,pid,stopped:src.reload}}/>}
      <Table size={6} rowKey={p=>p.pid} rows={[...list].reverse()} columns={[
        ["PID","pid"],["命令",p=><code className="block max-w-80 truncate">{[p.config.cmd,...(p.config.args||[])].join(" ")}</code>],
        ["状态",p=>p.running?"运行中":"已结束 · "+p.exitCode],
        ["操作",p=><div className={line}><Link onClick={()=>connect(p.pid)}>查看日志</Link>
          {p.running&&<Link danger onClick={()=>stop(p.pid)}>终止</Link>}</div>]
      ]}/>
    </>}
  </div>
}
