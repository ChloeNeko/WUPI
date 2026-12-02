// New Life attempt 3: click, pick, epilogue, fork, checks. The launcher is stable now.
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, idb, newLog, OUT } from './h3.mjs'
import { devLines } from './h3.mjs'
import { q } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 600)) }

await connect()
// ONE click on New Life, then wait until the menu is really open
await run(`document.querySelector('.chat-fate-btn.is-life').click()`)
let open = 'false'
for (let i = 0; i < 20; i++) { open = await run(`document.querySelector('.chat-fate-btn.is-life')?.getAttribute('aria-expanded') || 'gone'`); if (open === 'true') break; await sleep(500) }
const picked = await run(`(() => { const m = [...document.querySelectorAll('.chat-life-menu .menu-item')].find(x => x.textContent.includes('Tansy Grebe')); if (!m) return 'missing'; m.click(); return 'ok' })()`)
console.log('open', open, 'picked', picked)

// wait: epilogue appears (msgs > 79), streams, finishes; then time skip + fork + new story opens
let epilogue = null, newChatId = null, phase = 'waiting'
const t0 = Date.now()
while (Date.now() - t0 < 18 * 60 * 1000) {
  await sleep(5000)
  const s = await state()
  if (s.ai > 40 || s.msgs > 79) { phase = 'epilogue-seen'; if (!s.busy && (s.lastAi || '').length > 300 && !s.fate?.length) { epilogue = s.lastAi; phase = 'epilogue-done' } }
  const chats = await idb(`const chats = await get('wupi.chats.v1'); return chats.map(c => ({ id: c.id, updated: c.updatedAt }))`)
  const sorted = chats.sort((a, b) => a.updated - b.updated)
  if (sorted[sorted.length - 1].id !== CID) { newChatId = sorted[sorted.length - 1].id; phase = 'forked'; break }
  // the app may switch the view to the new story on its own
  if (epilogue && s.msgs < 40) { phase = 'story-switched'; newChatId = 'view-switched:' + sorted[sorted.length - 1].id; break }
}
await ck('F3-flow', { open, picked, phase, epilogueLen: (epilogue || '').length, epilogueHead: (epilogue || '').slice(0, 350), newChatId })
await shot('r3-pf-f3-state')
if (!newChatId || newChatId.startsWith('view-switched')) {
  // find the real new chat id
  const chats = await idb(`const chats = await get('wupi.chats.v1'); const cards = await get('wupi.cards.v1'); const t = cards.find(c => c.name === 'Tarnwick'); return chats.filter(c => c.cardId === t.id).map(c => c.id)`)
  await ck('F3-tarnwick-chats', { chats, old: CID })
  const newest = (await idb(`const chats = await get('wupi.chats.v1'); return chats.sort((a,b)=>a.updatedAt-b.updatedAt).map(c => c.id)`)).pop()
  newChatId = newest !== CID ? newest : null
}
if (!newChatId) { console.log('NO FORK'); process.exit(3) }
fs.writeFileSync(`${OUT}/newchat.txt`, newChatId)

const NEW = newChatId
const forkLocs = await q(NEW, 'SELECT l.id, l.name, l.kind, l.parent_id FROM locations l ORDER BY l.name')
const names = {}
for (const l of forkLocs) names[l.name] = (names[l.name] || 0) + 1
await ck('F3-fork', {
  dupLocationNames: Object.entries(names).filter(([n, c]) => c > 1),
  clock: await q(NEW, "SELECT value FROM meta WHERE key='clock'"),
  sefa: await q(NEW, "SELECT id, name, kind, alive FROM entities WHERE name LIKE '%Sefa%'"),
  newPlayer: await q(NEW, "SELECT id, name, kind, location_id FROM entities WHERE kind='player'"),
  memoriesOfSefa: await q(NEW, "SELECT m.entity_id, e.name, substr(m.text, 1, 90) AS t FROM npc_memories m JOIN entities e ON e.id = m.entity_id WHERE m.text LIKE '%Sefa%' LIMIT 8"),
  sefaItems: await q(NEW, "SELECT i.id, i.name, i.location_id FROM items i WHERE i.location_id = 5 ORDER BY i.id LIMIT 12"),
  meta: await q(NEW, "SELECT key, substr(value, 1, 140) AS v FROM meta WHERE key LIKE '%legacy%' OR key LIKE '%life%' OR key LIKE '%skip%' OR key = 'opening'"),
  engine: devLines().slice(-12),
})
console.log('NEW CHAT ID', NEW)
console.log('PHASE F3 DONE')
process.exit(0)
