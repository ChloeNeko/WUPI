// Prompt lab runner. First: cd src-tauri && cargo test lab_dump -- --ignored (writes engine/lab/).
// Then start a standalone llama-server with the app's flags and: node engine/lab.mjs <port> [filter]
// Prose jobs get the real dash bans. Prints each job's output and how long it took.
import fs from 'node:fs'
import path from 'node:path'

const port = process.argv[2]
const filter = process.argv[3] || ''
const dir = path.join(path.dirname(new URL(import.meta.url).pathname).replace(/^\/([A-Za-z]:)/, '$1'), 'lab')
const appdata = path.join(process.env.APPDATA, 'wupi', 'ai')
const bansFile = fs.readdirSync(appdata).find((f) => f.startsWith('bans2-')) || fs.readdirSync(appdata).find((f) => f.startsWith('bans-'))
const bans = bansFile ? JSON.parse(fs.readFileSync(path.join(appdata, bansFile), 'utf8')) : []
const out = []
for (const f of fs.readdirSync(dir).filter((f) => f.endsWith('.json') && f.includes(filter)).sort()) {
  const { name, body } = JSON.parse(fs.readFileSync(path.join(dir, f), 'utf8'))
  if (Array.isArray(body.logit_bias) && body.logit_bias.length === 0) body.logit_bias = bans.map((id) => [id, false])
  // The app gives JSON jobs the same bans (profiles::data), so the lab does too.
  if (body.json_schema && !body.logit_bias) body.logit_bias = bans.map((id) => [id, false])
  const t0 = Date.now()
  const r = await fetch(`http://127.0.0.1:${port}/completion`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) })
  const j = await r.json()
  const secs = ((Date.now() - t0) / 1000).toFixed(1)
  let text = j.content ?? JSON.stringify(j)
  if (body.json_schema) {
    try { text = JSON.stringify(JSON.parse(text), null, 1) } catch { text = 'INVALID JSON: ' + text }
  }
  const head = `===== ${name}  (${secs}s, ${j.timings?.predicted_n ?? '?'} tokens out, ${j.timings?.prompt_n ?? '?'} in)`
  console.log(head + '\n' + text + '\n')
  out.push(head + '\n' + text + '\n')
}
fs.writeFileSync(path.join(dir, `results${filter ? '-' + filter : ''}.txt`), out.join('\n'))
