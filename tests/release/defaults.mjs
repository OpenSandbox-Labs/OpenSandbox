// 使用发布包提供的工作区密钥，经公开 SDK 逐一验证模板，结束后释放实例。
import assert from 'node:assert/strict'
import { Sandbox } from 'e2b'
const url = process.env.OPENSANDBOX_URL || 'http://127.0.0.1:18789'
const apiKey = process.env.E2B_API_KEY
assert.ok(apiKey)
assert.match(url, /^http:\/\/127\.0\.0\.1:\d+$/)
for (const [name,cmd] of Object.entries({
  python: 'python3 -c "print(6*7)"',
  node: 'node -p "6*7"',
  java: "echo 'class Answer {public static void main(String[] a){System.out.println(6*7);}}' > Answer.java && javac Answer.java && java Answer",
  go: "echo 'package main; import \"fmt\"; func main(){fmt.Println(6*7)}' > answer.go && go run answer.go",
  browser: "echo '<h1>42</h1>' > public/index.html && wget -qO- http://127.0.0.1:8000/"
})) {
  const box = await Sandbox.create(name,{apiKey,apiUrl:url,sandboxUrl:url,timeoutMs:120000,requestTimeoutMs:60000})
  try {
    const result = await box.commands.run(cmd,{timeoutMs:60000,requestTimeoutMs:65000})
    assert.equal(result.stdout.trim(),name==='browser'?'<h1>42</h1>':'42')
    if(name==='browser'){
      const action=async body=>{
        const res=await fetch(url+'/sandboxes/'+box.sandboxId+'/browser',{method:'POST',headers:{'x-api-key':apiKey,'content-type':'application/json'},body:JSON.stringify(body)})
        assert.equal(res.status,200)
        return res.json()
      }
      await action({action:'start',width:1024,height:720})
      await action({action:'navigate',url:'http://127.0.0.1:8000/'})
      const snap=await action({action:'screen'})
      assert.equal(Buffer.from(snap.data,'base64').readUInt32BE(16),1024)
    }
    console.log('PASS',name)
  } finally { await box.kill() }
}
