import { execFileSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

// 接管需要停启 Worker。只允许专用验收栈，由测试脚本生成新命名空间和临时密钥。
const env = process.env
if (!/^osci[a-z0-9_-]*$/.test(env.COMPOSE_PROJECT_NAME || '') ||
    !/^http:\/\/127\.0\.0\.1:\d+$/.test(env.OPENSANDBOX_ARTIFACT_ENDPOINT || '') ||
    (env.OPENSANDBOX_NAMESPACE && !/^opensandbox_test_[a-f0-9]{12}$/.test(env.OPENSANDBOX_NAMESPACE))) {
  throw new Error('Requires a disposable osci Compose project and loopback artifact endpoint')
}
execFileSync('bash', ['tests/worker-takeover.sh'], {
  cwd: fileURLToPath(new URL('../../', import.meta.url)), stdio: 'inherit'
})
console.log('PASS checkpoint restored on node-b and returned to node-a')
