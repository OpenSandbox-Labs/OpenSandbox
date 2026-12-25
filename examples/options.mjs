// 远程调用须使用 HTTPS，避免示例把工作区密钥发往明文公网地址。
const url = new URL(process.env.OPENSANDBOX_URL || 'http://127.0.0.1:18789')
if (!(url.protocol === 'https:' || (url.protocol === 'http:' && url.hostname === '127.0.0.1')) ||
    url.username || url.password || url.pathname !== '/' || url.search || url.hash) {
  throw new Error('Use an HTTPS origin or http://127.0.0.1:18789')
}
const apiKey = process.env.E2B_API_KEY
if (!apiKey) throw new Error('Set E2B_API_KEY to a workspace key')
export const opts = {apiKey, apiUrl:url.origin, sandboxUrl:url.origin, requestTimeoutMs:60000}
