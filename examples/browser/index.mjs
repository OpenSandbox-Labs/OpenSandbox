import assert from 'node:assert/strict'
import { writeFile } from 'node:fs/promises'
import { Sandbox } from 'e2b'
import { opts } from '../options.mjs'

const box = await Sandbox.create('browser', opts)
try {
  await box.files.write('public/report.html', '<h1>Sales report</h1><button onclick="this.textContent=42">Calculate 6 × 7</button>')
  // Chromium 与测试页均在沙箱内运行，宿主只接收截图。
  await box.files.write('capture.cjs', `const { chromium } = require('/opt/browser/playwright-core')
async function capture() {
  const browser = await chromium.launch({
    executablePath: '/opt/browser/chrome-headless-shell',
    args: ['--single-process', '--no-zygote', '--disable-gpu', '--disable-software-rasterizer']
  })
  try {
    const page = await browser.newPage({ viewport: { width: 720, height: 480 } })
    await page.goto('http://127.0.0.1:8000/report.html')
    await page.getByRole('button').click()
    await page.getByText('42').waitFor()
    await page.screenshot({ path: 'report.png' })
  } finally {
    await browser.close()
  }
}
capture().catch(() => process.exit(1))`)
  await box.commands.run('node capture.cjs', { timeoutMs: 30000 })
  const png = Buffer.from(await box.files.read('report.png', { format: 'bytes' }))
  assert.equal(png.readUInt32BE(0), 0x89504e47)
  assert.equal(png.readUInt32BE(16), 720)
  assert.equal(png.readUInt32BE(20), 480)
  await writeFile('report.png', png, { flag: 'wx' })
  console.log('report.png: 720×480')
} finally {
  await box.kill()
}
