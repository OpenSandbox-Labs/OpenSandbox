import assert from 'node:assert/strict'
import {endpoint,pathOf} from '../editors/vscode/remote.js'
assert.equal(endpoint('http://127.0.0.1:18789/'),'http://127.0.0.1:18789')
assert.equal(endpoint('https://sandbox.example'),'https://sandbox.example')
for (const url of ['http://sandbox.example','https://user:pass@example.org','https://sandbox.example/p','file:///tmp']) assert.throws(()=>endpoint(url))
for (const path of ['/etc','/home/user2','/home/user/../foo','/home/user/x\0']) assert.throws(()=>pathOf({path}))
assert.equal(pathOf({path:'/home/user/文件'}),'/home/user/文件')
