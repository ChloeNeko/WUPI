// WUPI tool loop check against a standalone server: node engine/wupi-lab.mjs <port>
// Step 1 is the real request from the prompt lab (cargo test lab_dump -- --ignored). Later steps
// append canned tool results the way the app does, so the whole loop can be read end to end.
import fs from 'node:fs'
import path from 'node:path'

const port = process.argv[2] || '8817'
const which = process.argv[3] || 'wupi'
const dir = path.join(path.dirname(new URL(import.meta.url).pathname).replace(/^\/([A-Za-z]:)/, '$1'), 'lab')
const { body } = JSON.parse(fs.readFileSync(path.join(dir, fs.readdirSync(dir).find((f) => f.endsWith('-' + which + '.json'))), 'utf8'))
const appdata = path.join(process.env.APPDATA, 'wupi', 'ai')
const bansFile = fs.existsSync(appdata) && fs.readdirSync(appdata).find((f) => f.startsWith('bans2-'))
if (bansFile) body.logit_bias = JSON.parse(fs.readFileSync(path.join(appdata, bansFile), 'utf8')).map((id) => [id, false])

const OPEN = '<|turn>model\n<|channel>thought\n<channel|>'
const turn = (role, text) => `<|turn>${role}\n${text}<turn|>\n`
// Canned results for whatever it calls.
const fake = {
  list_cards: [{ card: 'card1', kind: 'world', name: 'Harrowmere', description: 'A rain soaked harbor town where the river gods keep accounts...' }, { card: 'card2', kind: 'character', cast: 'solo', name: 'Oda', description: 'Gruff innkeeper.' }],
  list_codex: [{ codex: 'codex1', name: 'Harrowmere Lore', entries: 1, attached_to: ['Harrowmere'] }],
  read_codex: { codex: 'codex1', name: 'Harrowmere Lore', entries: [{ entry: 'entry1', keywords: ['harbor', 'docks'], description: 'The docks belong to whoever pays the harbormaster.' }], attached_to: [{ card: 'card1', name: 'Harrowmere' }] },
  read_card: { card: 'card1', kind: 'world', name: 'Harrowmere', description: 'A rain soaked harbor town.', introductions: ['Rain.'], codex: [{ codex: 'codex1', name: 'Harrowmere Lore' }] },
  create_codex: { codex: 'codex2', entries: ['entry2', 'entry3'] },
  update_codex: { codex: 'codex1', changed: ['add_entries'], added: ['entry2'] },
  update_card: { card: 'card1', changed: ['attach_codex'] },
  list_people: [{ person: 11, name: 'Oda', kind: 'npc', alive: true, where: 'The Drowned Lantern', attitude: 'warm', has_mind: true }, { person: 14, name: 'Bram Otlee', kind: 'npc', alive: true, where: 'Harbor Steps', attitude: 'neutral', has_mind: true }],
  read_person: { person: 11, name: 'Oda', kind: 'npc', description: 'Innkeeper of the Drowned Lantern', alive: true, condition: 'unhurt', hostile: false, where: 'The Drowned Lantern', personality: 'Gruff but kind, soft spot for strays', goals: ['Keep the inn afloat'], doing: 'wiping mugs', feels: 'content', toward_player: { trust: 'trusts', affection: 'fond', fear: 'unafraid' }, honesty: 'honest', greed: 'average', hidden: { intends: '', deceiving_the_player: false, knows_about_player: [] }, remembers_about_player: ['Wren paid for a room in advance.'], relationships: [] },
  change_person: { person: 11, name: 'Oda', changed: ['trust', 'affection', 'feels'] },
  add_memory: { memory: 88 },
}

// The request's first step thinks first, in a call of its own, as wupi.rs does.
const THINK = '<|turn>model\n<|channel>thought\n'
let prompt = body.prompt.slice(0, body.prompt.length - OPEN.length) + THINK
{
  const t0 = Date.now()
  const r = await (await fetch(`http://127.0.0.1:${port}/completion`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ prompt, id_slot: body.id_slot, cache_prompt: true, n_predict: 400, stop: ['<channel|>', '<turn|>', '<|turn>'], temperature: 0.7, top_k: 64, min_p: 0.1, logit_bias: body.logit_bias }) })).json()
  const thought = (r.content ?? '').trim()
  console.log(`--- thinking (${((Date.now() - t0) / 1000).toFixed(1)}s, ${r.timings?.predicted_n} out)\n${thought}\n`)
  prompt += thought + '\n<channel|>'
}
for (let step = 1; step <= 5; step++) {
  const t0 = Date.now()
  const r = await fetch(`http://127.0.0.1:${port}/completion`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ ...body, prompt }) })
  const j = await r.json()
  const raw = (j.content ?? '').trim()
  console.log(`--- step ${step} (${((Date.now() - t0) / 1000).toFixed(1)}s, ${j.timings?.predicted_n} out, ${j.timings?.prompt_n} in)\n${raw}\n`)
  let v
  try { v = JSON.parse(raw) } catch (e) { console.log('INVALID JSON', j.error ?? ''); break }
  prompt += raw + '<turn|>\n'
  if (!v.calls) break
  const lines = v.calls.map((c) => JSON.stringify({ tool: c.tool, ok: true, result: fake[c.tool] ?? { done: true } }))
  prompt += turn('user', `<results>\n${lines.join('\n')}\n</results>`) + OPEN
}
