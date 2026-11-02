// Prints one lab job's raw output, whitespace and all. node engine/lab-raw.mjs <port> <file-filter>
import fs from 'node:fs'
import path from 'node:path'
const [port, filter] = process.argv.slice(2)
const dir = path.join(path.dirname(new URL(import.meta.url).pathname).replace(/^\/([A-Za-z]:)/, '$1'), 'lab')
const f = fs.readdirSync(dir).find((f) => f.includes(filter) && f.endsWith('.json'))
const { body } = JSON.parse(fs.readFileSync(path.join(dir, f), 'utf8'))
if (process.argv[4]) body.prompt = body.prompt.replace('<turn|>\n<|turn>user', '\n\n' + process.argv[4] + '<turn|>\n<|turn>user')
const j = await (await fetch(`http://127.0.0.1:${port}/completion`, { method: 'POST', body: JSON.stringify(body) })).json()
console.log(JSON.stringify(j.content))
console.log('tokens', j.timings.predicted_n, 'chars', j.content.length)
