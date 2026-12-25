import { useEffect, useState } from "react"
import { Plus } from "@openai/apps-sdk-ui/components/Icon"
import { api, useApp, useData, useListState, ops, date, line, desc, Header, Btn, Link, Data, Table, Text, Select, Toggle, Editor, ErrorLine, Status, Facts, Refresh, Tabs } from "./ui"

const roles={viewer:"只读成员",editor:"协作者"}
// 仅在当前标签页恢复尚未到期的挑战。验证码只保留在输入框中。
const pendingKey="opensandbox.emailChallenge"
function pendingLogin(){
  if(ops)return
  const saved=JSON.parse(sessionStorage.getItem(pendingKey)||"null")
  if(saved?.expires>Date.now())return saved
  sessionStorage.removeItem(pendingKey)
}
export function Login({onLogin,error:start}){
  const [pending]=useState(pendingLogin)
  const [email,address]=useState(pending?.email||"")
  const [code,enter]=useState("")
  const [challenge,set]=useState(pending?.id)
  const [until,resendAt]=useState(pending?.retry||0)
  const [now,tick]=useState(Date.now)
  const wait=Math.max(0,Math.ceil((until-now)/1000))
  const [busy,loading]=useState(false)
  const [error,fail]=useState(start)
  useEffect(()=>{
    if(wait>0){const handle=setTimeout(()=>tick(Date.now()),1000);return()=>clearTimeout(handle)}
  },[now,until])
  async function submit(e,send=false){
    e.preventDefault()
    if(busy)return
    loading(true);fail(null)
    try{
      if(ops){
        await onLogin(await api("/ops/login",{},"POST",{"X-Admin-Key":code}))
      }else if(send||!challenge){
        const reply=await api("/console/login/code",{email})
        const time=Date.now(),retry=time+reply.resendAfter*1000
        sessionStorage.setItem(pendingKey,JSON.stringify({email,id:reply.challengeID,retry,expires:time+reply.expiresIn*1000}))
        enter("");set(reply.challengeID);tick(time);resendAt(retry)
      }else {
        const result=await api("/console/login",{email,challengeID:challenge,code})
        sessionStorage.removeItem(pendingKey)
        await onLogin(result)
      }
    }catch(e){fail(e)}finally{loading(false)}
  }
  return <main className="flex min-h-dvh items-center justify-center p-6 text-sm">
    <form onSubmit={submit} className="w-full max-w-sm flex flex-col gap-5">
      <img alt="OpenSandbox" src="/assets/opensandbox.svg" className="size-10"/>
      <h1 className="text-2xl font-semibold">{ops?"OpenSandbox 运维中心":challenge?"验证邮箱":"登录 OpenSandbox"}</h1>
      {ops?<>
        <Text label="管理员令牌" type="password" value={code} onChange={enter} required autoComplete="current-password"/>
        <Btn primary type="submit" loading={busy}>登录</Btn>
        <p>在服务节点执行 <code>./opensandbox admin</code>，使用生成的一次性链接登录。</p></>:<>
        {challenge?<div className="space-y-4">
          <div className="flex justify-between items-baseline gap-3">
            <span className="wrap-anywhere">{email}</span><Link disabled={busy} onClick={()=>{sessionStorage.removeItem(pendingKey);set(null);fail(null);enter("");resendAt(0)}}>更换邮箱</Link>
          </div>
          <Text label="邮箱验证码" value={code} onChange={v=>enter(v.replace(/\D/g,"").slice(0,6))}
            autoComplete="one-time-code" inputMode="numeric" pattern="[0-9]{6}" autoFocus required placeholder="6 位数字"/>
          <div className="flex justify-between text-xs"><span className={desc}>5 分钟内有效</span>
            <Link disabled={busy||wait>0} onClick={e=>submit(e,true)}>{wait>0?wait+" 秒后重发":"重新发送"}</Link></div>
        </div>:<Text label="邮箱" autoFocus type="email" required maxLength={254} autoComplete="email" placeholder="you@example.com"
          value={email} onChange={v=>address(v.trim())}/>}
        <Btn block primary size="xl" loading={busy} disabled={busy||!!challenge&&code.length!==6} type="submit">{challenge?"登录":"发送验证码"}</Btn>
        {!challenge&&<p className={desc}>首次验证邮箱后，将自动创建个人工作区。</p>}
      </>}
      <ErrorLine error={error}/>
    </form>
  </main>
}

export function Mailer(){
  const {open}=useApp()
  const src=useData("mailer")
  function configure(r){
    open(close=><Editor title="配置 Gmail SMTP" {...{close}} initial={{email:r.email||""}}
      save={v=>api("mailer",v,"PUT")} message="Gmail SMTP 身份已验证，配置已保存" confirm="验证并保存">
      {(_,f)=><>
        <Text label="发件邮箱" type="email" autoComplete="off" required {...f("email")}/>
        <Text label="Google 应用专用密码" type="password" autoComplete="new-password" required minLength={16} maxLength={64}
          placeholder="16 位应用专用密码" {...f("appPassword")}/>
        <p className="text-secondary">开启两步验证后，前往 <a className="text-info hover:underline" target="_blank" rel="noreferrer"
          href="https://myaccount.google.com/apppasswords">Google 账号</a> 生成专用密码。请勿填入网页登录密码。</p>
        <Facts entries={{服务器:"smtp.gmail.com",加密:"TLS · 465"}}/>
      </>}
    </Editor>)
  }
  function test(r){
    open(close=><Editor title="发送测试邮件" close={close} save={()=>api("mailer/test",{})} confirm="发送" message="测试邮件已提交给 SMTP 服务器">
      <p>将向发件邮箱 {r.email} 发送一封测试邮件。</p>
    </Editor>)
  }
  const remove=()=>open(close=><Editor title="停用发信" close={close} save={()=>api("mailer",null,"DELETE")} danger confirm="停用">
    <p>确认删除发件配置？用户将无法申请新的登录验证码。</p>
  </Editor>)
  return <>
    <Header title="邮件服务"><Refresh onClick={src.reload}/></Header>
    <Data source={src}>{r=><section className="max-w-xl space-y-6">
      <div className={line}><h2 className="text-base font-semibold">Gmail SMTP</h2>
        <Status value={r.configured?"enabled":"disabled"}>{r.configured?"已配置":"未配置"}</Status></div>
      <Facts entries={{发件邮箱:r.email||"—",服务器:"smtp.gmail.com",加密:"TLS · 465",最近验证:date(r.updatedAt),
        验证码有效期:"5 分钟",重新发送:"60 秒后",错误次数上限:"5 次"}}/>
      <div className={line}>
        <Btn primary onClick={()=>configure(r)}>{r.configured?"更新配置":"配置发件邮箱"}</Btn>
        {r.configured&&<><Btn onClick={()=>test(r)}>发送测试邮件</Btn><Btn quiet danger onClick={remove}>停用</Btn></>}
      </div>
    </section>}</Data>
  </>
}

export function Members(){
  const {me,open,params,switchTeam,notify}=useApp()
  const owner=me.access==="owner"
  const [tab,select]=useListState("tab",params.get("tab")==="invites"||!owner?"invites":"members")
  const src=useData(owner?"members":null,10)
  const self=useData("me",15)
  const edit=r=>open(close=><Editor {...{close}} title={r?"更改角色":"添加成员"} initial={{email:r?.email||"",role:r?.role||"viewer",notify:false}}
    confirm={r?"保存":"添加成员"} save={v=>r?api("members/"+r.id,{role:v.role},"PATCH"):api("members",v)}
    message={false} done={item=>notify(r?"成员角色已更新":item.delivery?.status==="smtp_accepted"?"已创建邀请，发件服务器已接收邮件":item.delivery?"邀请已创建，邮件投递未确认。可从成员列表重发。":"已创建邀请，对方登录后可确认加入")}>
    {(v,f)=><>
      <Text required type="email" label="成员邮箱" maxLength={254} disabled={!!r} {...f("email")}/>
      <Select label="工作区角色" options={roles} {...f("role")}/>
      <p className={desc}>{v.role==="editor"?"协作者可以运行代码、查看文件、操作沙箱和存储卷。请只授予可信成员。":"只读成员可查看资源信息和监控，无权访问文件、命令内容或密钥。"}</p>
      {!r&&<><Toggle {...f("notify")}>同时发送邀请邮件</Toggle>
      <p className={desc}>邀请 7 天内有效。对方登录后在「收到的邀请」里确认加入。</p></>}
    </>}
  </Editor>)
  const remind=r=>open(close=><Editor close={close} title="发送邀请邮件" confirm="发送" message="发件服务器已接收邮件"
      save={()=>api("members/"+r.id+"/remind",{})}>
    <Facts entries={{收件人:r.email,角色:roles[r.role],邀请到期:date(r.expiresAt)}}/>
  </Editor>)
  const remove=r=>open(close=><Editor close={close} title={r.accepted?"移除成员":"撤回邀请"} danger confirm={r.accepted?"移除":"撤回"}
      save={()=>api("members/"+r.id,null,"DELETE")}>
    <p>{r.accepted?"移除后，该成员失去此工作区的访问权限。":"撤回后，这条邀请失效。"}</p>
    <p>{r.email}</p>
  </Editor>)
  function respond(r,accept){
    open(close=><Editor close={close} title={accept?"加入工作区":"拒绝邀请"} danger={!accept} confirm={accept?"加入并切换":"拒绝邀请"}
      save={()=>api("invitations/"+r.id,{accept})} done={out=>{if(out.accepted)switchTeam(out.team)}}>
      <Facts entries={{工作区:r.name,所属租户:r.title,工作区ID:r.team,角色:roles[r.role]}}/>
    </Editor>)
  }
  return <>
    <Header title="工作区成员"><Refresh onClick={()=>{src.reload();self.reload()}}/>
      {owner&&tab==="members"&&<Btn primary onClick={()=>edit()}><Plus/>添加成员</Btn>}
    </Header>
    <Tabs value={tab} onChange={select} options={{...(owner&&{members:"成员列表"}),invites:"收到的邀请"}}/>
    {tab==="members"&&owner?<Data source={src}>{rows=><Table remember="members" rows={[{id:"owner",email:me.email,role:"owner"},...rows]} columns={[
      ["邮箱","email"],["角色",r=>r.role==="owner"?"所有者":roles[r.role]],["状态",r=>r.role==="owner"||r.accepted?
        <Status value="enabled">已加入</Status>:r.expired?<Status value="disabled">已过期</Status>:<Status value="pending">待确认</Status>],["加入时间",r=>r.accepted?date(r.accepted):r.expired||!r.expiresAt?"—":"至 "+date(r.expiresAt)],
      ["操作",r=>r.role==="owner"?"—":<div className={line}>{!r.expired&&<Link onClick={()=>edit(r)}>更改角色</Link>}
        {!r.accepted&&!r.expired&&<Link onClick={()=>remind(r)}>{r.notified_at?"重发邮件":"发送邮件"}</Link>}
        <Link danger onClick={()=>remove(r)}>{r.accepted?"移除":"撤回邀请"}</Link></div>],
    ]}/>}</Data>:<Data source={self}>{data=><Table remember="invites" rows={data.invitations} empty="暂无收到的邀请" columns={[
      ["工作区","name"],["工作区 ID","team"],["所属租户","title"],["角色",r=>roles[r.role]],["到期时间",r=>date(r.expiresAt)],
      ["操作",r=><div className={line}><Link onClick={()=>respond(r,true)}>加入</Link><Link danger onClick={()=>respond(r,false)}>拒绝</Link></div>],
    ]}/>}</Data>}
  </>
}

export function Setup({pin,done}){
  const [email,address]=useState("")
  const [title,name]=useState("")
  const [busy,loading]=useState(false)
  const [error,fail]=useState(null)
  const [keys,show]=useState(null)
  async function create(e){
    e.preventDefault()
    if(busy)return
    pin();loading(true);fail(null)
    try{show(await api("setup",{email,title}))}
    catch(e){fail(e)}finally{loading(false)}
  }
  return <main className="flex min-h-dvh items-center justify-center p-6 text-sm">
    <form onSubmit={create} className="w-full max-w-md flex flex-col gap-5">
      <img alt="OpenSandbox" src="/assets/opensandbox.svg" className="size-10"/>
      <h1 className="text-2xl font-semibold">{keys?"保存凭据":"初始化工作区"}</h1>
      {keys?<>
        <p>以下凭据仅显示一次。管理员令牌用于登录运维中心，API Key 用于访问工作区。</p>
        <label>管理员令牌<code className="block select-all break-all mt-2">{keys.adminToken}</code></label>
        <label>API Key<code className="block select-all break-all mt-2">{keys.apiKey}</code></label>
        <Btn primary type="button" onClick={done}>已保存，进入运维中心</Btn>
      </>:<>
        <Text label="工作区所有者邮箱" type="email" autoComplete="email" value={email} onChange={address} required maxLength={254}/>
        <Text label="工作区名称" value={title} onChange={name} required maxLength={48}/>
        <Btn primary type="submit" loading={busy}>创建工作区并生成凭据</Btn>
        <Btn type="button" disabled={busy} onClick={done}>稍后设置</Btn>
        <ErrorLine error={error}/>
      </>}
    </form>
  </main>
}
