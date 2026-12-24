// 上传到沙箱内的无模型示例，依赖 Node 标准库。仅监听沙箱回环。
const http = require('node:http')
const http2 = require('node:http2')
const { createHash, randomUUID } = require('node:crypto')
const tasks = new Map()
const sessions = new Map()
// 这是客体应用自己的版本映射。既有会话保留原处理函数和访问计数，发布失败不更新 stable。
const versions = Object.freeze({
  v1: count=>({version:'v1',message:'hello',count}),
  v2: count=>({version:'v2',message:'你好',count}),
})
const releases = [{endpoint:'stable',version:'v1'}]
let streams = 0

function hasCredential(headers) {
  return Object.keys(headers).some(name =>
    /^(authorization|cookie|proxy-authorization|x-api-key|x-access-token|e2b-|x-opensandbox-|x-admin-|x-forwarded-)/.test(name))
}
const app = http.createServer(async (req,res)=>{
  const chunks=[]
  for await (const data of req) chunks.push(data)
  const body=Buffer.concat(chunks).toString()
  const json=(value,status=200)=>{
    res.writeHead(status,{'content-type':'application/json','set-cookie':'bad=1','x-opensandbox-worker':'never','etag':'"fixture"'})
    res.end(JSON.stringify(value))
  }
  if(hasCredential(req.headers))return json({error:'credential leaked'},500)
  switch(req.url.split('?')[0]) {
    case '/health':return json({status:'up',streams})
    case '/release': {
      if(req.method==='GET')return json(releases)
      const {endpoint,version}=JSON.parse(body)
      if(req.method!=='POST'||endpoint!=='stable'||!Object.hasOwn(versions,version))return json({},400)
      releases.push({endpoint,version})
      return json(releases.at(-1))
    }
    case '/stable': {
      if(req.method!=='POST'||!body)return json({},400)
      if(!sessions.has(body))sessions.set(body,{handler:versions[releases.at(-1).version],count:0})
      const session=sessions.get(body)
      return json(session.handler(++session.count))
    }
    case '/mcp': {
      if(req.method!=='POST')return json({},405)
      const {id,method,params}=JSON.parse(body)
      if(id===undefined){res.writeHead(202);return res.end()}
      const result=method==='initialize'?
        {protocolVersion:'2025-11-25',capabilities:{tools:{}},serverInfo:{name:'sandbox-example',version:'1.0.0'}}:
        method==='tools/list'?{tools:[{name:'echo',inputSchema:{type:'object',properties:{value:{type:'string'}},required:['value']}}]}:
        method==='tools/call'?{content:[{type:'text',text:params.arguments.value}]}:{}
      return json({jsonrpc:'2.0',id,result})
    }
    case '/a2a': {
      const {id,method,params}=JSON.parse(body)
      if(method==='message/send'){
        const task={kind:'task',id:randomUUID(),contextId:randomUUID(),status:{state:'working'},history:[params.message]}
        tasks.set(task.id,task)
        return json({jsonrpc:'2.0',id,result:task})
      }
      const task=tasks.get(params.id)
      if(!task)return json({jsonrpc:'2.0',id,error:{code:-32001,message:'Task not found'}})
      if(method==='tasks/cancel')task.status.state='canceled'
      return json({jsonrpc:'2.0',id,result:task})
    }
    case '/ag-ui': {
      const {threadId,runId}=JSON.parse(body)
      const messageId='answer'
      const events=[
        {type:'RUN_STARTED',threadId,runId},
        {type:'TEXT_MESSAGE_START',messageId,role:'assistant'},
        {type:'TEXT_MESSAGE_CONTENT',messageId,delta:'完成'},
        {type:'TEXT_MESSAGE_END',messageId},
        {type:'RUN_FINISHED',threadId,runId},
      ]
      res.writeHead(200,{'content-type':'text/event-stream'})
      let i=Number(req.headers['last-event-id']||0)
      const send=()=>{
        if(res.destroyed || i>=events.length)return res.end()
        res.write('id: '+(i+1)+'\ndata: '+JSON.stringify(events[i++])+'\n\n')
        setTimeout(send,80)
      }
      return send()
    }
    case '/stall':
    case '/live':
      streams++
      res.on('close',()=>streams--)
      if(req.url==='/stall')return
      res.writeHead(200,{'content-type':'text/event-stream'})
      res.write('data: open\n\n')
      return
    case '/large':
      res.writeHead(200,{'content-length':32*1024*1024})
      return res.end()
    default:
      return json({method:req.method,path:req.url,host:req.headers.host,body},req.method==='POST'?201:200)
  }
})

// 测试客户端仅发送单帧短消息。验证浏览器方向已掩码并保留文本与二进制帧。
app.on('upgrade',(req,socket)=>{
  if(hasCredential(req.headers))return socket.destroy()
  const hash=createHash('sha1').update(req.headers['sec-websocket-key']+'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64')
  socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: '+hash+'\r\n\r\n')
  socket.on('error',()=>{})
  let buf=Buffer.alloc(0)
  socket.on('data',data=>{
    buf=Buffer.concat([buf,data])
    while(buf.length>=6){
      const op=buf[0]&15, len=buf[1]&127
      if(len>125 || !(buf[1]&128))return socket.destroy()
      if(buf.length<len+6)return
      const out=Buffer.alloc(2+len)
      out[0]=128|(op===9?10:op)
      out[1]=len
      for(let i=0;i<len;i++)out[i+2]=buf[i+6]^buf[2+i%4]
      buf=buf.subarray(6+len)
      if(op===8)return socket.end(out)
      socket.write(out)
    }
  })
})
app.listen(8070,'127.0.0.1')

// 单个 protobuf StringValue 请求，原样回送两条 gRPC 消息，以 trailers 确认最终状态。
const rpc=http2.createServer()
rpc.on('stream',(stream,h)=>{
  const frames=[]
  stream.on('error',()=>{})
  stream.on('data',data=>frames.push(data))
  stream.on('end',()=>{
    const denied=h[':path']==='/opensandbox.Echo/Deny'||hasCredential(h)
    stream.respond({':status':200,'content-type':'application/grpc'},{waitForTrailers:true})
    stream.on('wantTrailers',()=>stream.sendTrailers({'grpc-status':denied?'7':'0'}))
    if(denied)return stream.end()
    const payload=Buffer.concat(frames)
    stream.write(payload)
    if(h[':path']==='/opensandbox.Echo/Hold'){
      streams++
      stream.on('close',()=>streams--)
      return
    }
    setTimeout(()=>stream.end(payload),100)
  })
})
rpc.listen(8071,'127.0.0.1')
