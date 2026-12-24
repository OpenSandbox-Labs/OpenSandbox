import {readFileSync} from 'node:fs'
import {assert,client} from './runtime.mjs'
assert.match(process.env.OPENSANDBOX_NAMESPACE, /^opensandbox_test_/)
const a=await client()
const imageDigest=readFileSync('.cache/imports/os-test-dockerfile','utf8').trim()
const t=await a.ui('templates',{name:'dockerfile-'+Date.now(),imageDigest,
  startCommand:'cat /opt/imported/message > result',readyCommand:'test -s result'})
assert.equal(t.status,'ready')
const s=await a.api('/sandboxes',{templateID:t.id,timeout:120})
try {
  const r=await a.ui('sandboxes/'+s.sandboxID+'/tool',{type:'shell',code:'cat result'})
  assert.match(Buffer.from(r.stdout,'base64').toString(),/^template-build-\d+/)
  console.log('PASS Dockerfile template inside gVisor')
} finally { await a.remove(s.sandboxID) }
