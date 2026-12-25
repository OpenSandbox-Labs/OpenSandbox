import assert from 'node:assert/strict'
import { writeFile } from 'node:fs/promises'
import { Sandbox } from '@e2b/code-interpreter'
import { opts } from '../options.mjs'

const box = await Sandbox.create('code-interpreter-v1', opts)
try {
  await box.files.write('sales.csv', 'amount\n12\n18\n30\n')
  const result = await box.runCode(`import csv, json
with open('/home/user/sales.csv') as source:
    amounts = [int(row['amount']) for row in csv.DictReader(source)]
with open('/home/user/summary.json', 'w') as output:
    json.dump(dict(total=sum(amounts), mean=sum(amounts)/len(amounts)), output)`, { language: 'python' })
  assert.ok(!result.error, 'Python analysis failed')
  const summary = JSON.parse(await box.files.read('summary.json'))
  assert.deepEqual(summary, { total: 60, mean: 20 })
  await writeFile('summary.json', JSON.stringify(summary) + '\n', { flag: 'wx' })
  console.log('summary.json: total=60 mean=20')
} finally {
  await box.kill()
}
