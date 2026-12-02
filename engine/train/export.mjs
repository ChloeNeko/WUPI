// Pulls every interpreter call out of the session logs (C:\WUPI\logs\*.log) into
// engine/train/data/turns.jsonl: one line per distinct turn, with the full request, its schema,
// the local model's answer, and the user turn alone (what the bank and the labeler need).
// Only calls in the current shape (a schema with "goes") count, and only first readings: votes
// (hot) and second looks (asked with hints) are left out, since they aren't how a turn is read.
//   node engine/train/export.mjs [logs folder]
import fs from 'node:fs'
import path from 'node:path'

const here = path.dirname(new URL(import.meta.url).pathname).replace(/^\/([A-Za-z]:)/, '$1')
const root = path.resolve(here, '..', '..')
const logs = process.argv[2] || path.join(root, 'logs')
const outDir = path.join(here, 'data')
fs.mkdirSync(outDir, { recursive: true })

// Each logged call: its settings (one JSON line), its prompt, its output, then the rest.
const CALL = /┌─ call #(\d+) settings\n(.*)\n  ├─ call #\1 prompt \(\d+ characters\)\n([\s\S]*?)\n  ├─ call #\1 output\n([\s\S]*?)\n  (?:├─ call #\1 timings|└─ end of call #\1)/g

const lastTurn = (prompt, role) => {
  const open = `<|turn>${role}\n`
  const at = prompt.lastIndexOf(open)
  if (at < 0) return null
  const end = prompt.indexOf('<turn|>', at)
  return end < 0 ? null : prompt.slice(at + open.length, end)
}

const seen = new Set()
const rows = []
let calls = 0
for (const f of fs.existsSync(logs) ? fs.readdirSync(logs).filter((f) => f.endsWith('.log')).sort() : []) {
  const text = fs.readFileSync(path.join(logs, f), 'utf8').replace(/\r\n/g, '\n')
  for (const m of text.matchAll(CALL)) {
    let settings
    try { settings = JSON.parse(m[2]) } catch { continue }
    if (settings.id_slot !== 1 || !settings.n_predict) continue
    calls++
    if (!settings.json_schema?.properties?.goes) continue
    if ((settings.temperature ?? 0) > 0.2) continue
    const prompt = m[3]
    const user = lastTurn(prompt, 'user')
    if (!user || user.includes('<second_look>')) continue
    const system = lastTurn(prompt.slice(0, prompt.indexOf('<|turn>user\n')), 'system')
    if (!system || seen.has(user)) continue
    let local
    try { local = JSON.parse(m[4].trim()) } catch { continue }
    seen.add(user)
    rows.push({ log: f, call: Number(m[1]), system, user, prompt, schema: settings.json_schema, local })
  }
}
fs.writeFileSync(path.join(outDir, 'turns.jsonl'), rows.map((r) => JSON.stringify(r)).join('\n') + (rows.length ? '\n' : ''))
console.log(`${calls} interpreter calls in ${logs}, ${rows.length} distinct turns in the current shape -> engine/train/data/turns.jsonl`)
