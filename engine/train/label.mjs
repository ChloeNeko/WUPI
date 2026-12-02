// Has a stronger online model read every exported turn (engine/train/data/turns.jsonl) the way
// the interpreter should, using the same instructions and the same schema, and writes:
// - data/labeled.jsonl: each turn with the local answer, the online answer, and whether they agree;
// - data/review.md: every turn where they disagree, side by side, to skim before trusting them.
// Uses the API set up in WUPI's Settings > API (%APPDATA%\wupi\ai\api.json), or WUPI_LABEL_URL,
// WUPI_LABEL_KEY and WUPI_LABEL_MODEL. Already labeled turns are skipped, so it can be stopped
// and run again. A turn is about 2,500 tokens in and 60 out.
//   node engine/train/label.mjs [--limit N]
import fs from 'node:fs'
import path from 'node:path'

const here = path.dirname(new URL(import.meta.url).pathname).replace(/^\/([A-Za-z]:)/, '$1')
const data = path.join(here, 'data')
const limitAt = process.argv.indexOf('--limit')
const limit = limitAt > 0 ? Number(process.argv[limitAt + 1]) : Infinity

let saved = {}
try { saved = JSON.parse(fs.readFileSync(path.join(process.env.APPDATA || '', 'wupi', 'ai', 'api.json'), 'utf8')) } catch {}
const cfg = saved.config || {}
const base = (process.env.WUPI_LABEL_URL || cfg.baseUrl || '').trim().replace(/\/+$/, '')
const key = (process.env.WUPI_LABEL_KEY || cfg.key || '').trim()
const model = (process.env.WUPI_LABEL_MODEL || cfg.model || '').trim()
const json = saved.caps?.json || 'schema'
if (!base || !key || !model) {
  console.error('No online API: set one up in WUPI (Settings > API), or set WUPI_LABEL_URL, WUPI_LABEL_KEY and WUPI_LABEL_MODEL.')
  process.exit(1)
}

const read = (f) => (fs.existsSync(f) ? fs.readFileSync(f, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l)) : [])
const turns = read(path.join(data, 'turns.jsonl'))
const labeledFile = path.join(data, 'labeled.jsonl')
const done = new Set(read(labeledFile).map((r) => r.user))

// What an answer decides, to tell agreement: leaving or not, where to, and what to what.
const sig = (a) => {
  const acts = (a.actions || []).map((x) => `${x.kind}>${x.target ?? (x.target_name || '').toLowerCase()}`).sort().join(',')
  const trip = a.travel ? a.travel.to ?? (a.travel.to_name || '').toLowerCase() : ''
  return `${a.travel ? 'leaves' : a.goes}|${trip}|${acts}`
}

let tokensIn = 0
let tokensOut = 0
let n = 0
for (const t of turns) {
  if (done.has(t.user) || n >= limit) continue
  const body = {
    model,
    temperature: 0,
    messages: [
      { role: 'system', content: t.system.replace(/The turns before the real one[^\n]*\n\n?/, '') + '\n\nAnswer with the JSON object only.' },
      { role: 'user', content: t.user },
    ],
  }
  if (json === 'schema') body.response_format = { type: 'json_schema', json_schema: { name: 'answer', schema: t.schema, strict: false } }
  else if (json === 'object') body.response_format = { type: 'json_object' }
  const res = await fetch(`${base}/chat/completions`, { method: 'POST', headers: { 'content-type': 'application/json', authorization: `Bearer ${key}` }, body: JSON.stringify(body) })
  const j = await res.json().catch(() => ({}))
  if (!res.ok) {
    console.error(`stopped: the API said ${res.status} ${j.error?.message || ''}`)
    break
  }
  tokensIn += j.usage?.prompt_tokens || 0
  tokensOut += j.usage?.completion_tokens || 0
  const raw = (j.choices?.[0]?.message?.content || '').replace(/^```(json)?|```$/g, '').trim()
  let label
  try { label = JSON.parse(raw) } catch {
    console.error(`turn ${t.log} #${t.call}: the answer wasn't JSON, skipped`)
    continue
  }
  if (!['stays', 'leaves'].includes(label.goes) || !Array.isArray(label.actions)) {
    console.error(`turn ${t.log} #${t.call}: the answer isn't in the interpreter's shape, skipped`)
    continue
  }
  const agree = sig(label) === sig(t.local)
  fs.appendFileSync(labeledFile, JSON.stringify({ user: t.user, prompt: t.prompt, local: t.local, label, agree }) + '\n')
  n++
  process.stdout.write(agree ? '.' : 'x')
}
console.log(`\n${n} turns labeled this run (${tokensIn} tokens in, ${tokensOut} out).`)

// The review: every disagreement, newest labels included.
const all = read(labeledFile)
const player = (u) => (u.match(/<player>\n?([\s\S]*?)\n?<\/player>/) || [])[1]?.trim() || ''
const off = all.filter((r) => !r.agree)
const md = [`# Interpreter review\n\n${all.length} turns labeled, ${off.length} where the local model and the online one disagree.\n`]
for (const r of off) {
  md.push(`## ${player(r.user)}\n\n- Local: \`${sig(r.local)}\`\n- Online: \`${sig(r.label)}\`\n`)
}
fs.writeFileSync(path.join(data, 'review.md'), md.join('\n'))
console.log(`${off.length} disagreements -> engine/train/data/review.md`)
