// Phase F resume: New Life (one click, retried until the button exists), epilogue, fork checks.
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, idb, tryClick, newLog, OUT } from './h3.mjs'
import { devLines, whereIs } from './h3.mjs'
import { q, money, inv, clock } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }

await connect()
// ONE click on New Life (retry until the element exists; every attempt logged)
let clicked = false
for (let i = 0; i < 15 && !clicked; i++) {
  clicked = await tryClick(`document.querySelector('.chat-fate-btn.is-life')`, 'New Life (one click)')
  if (!clicked) await sleep(2000)
}
if (!clicked) { console.log('NO NEW LIFE BUTTON'); process.exit(2) }
await sleep(2500)
await shot('r3-pf-life-menu-open')

// who to play: Tansy Grebe
let picked = false
for (let i = 0; i < 10 && !picked; i++) {
  picked = await tryClick(`[...document.querySelectorAll('.chat-life-menu .menu-item')].find(m => m.textContent.includes('Tansy Grebe'))`, 'pick Tansy Grebe')
  if (!picked) await sleep(2000)
}
await ck('F-life-picked', { clicked, picked })

// wait for the epilogue to be written (it streams; then the world forks and a new story opens)
let epilogue = null
let forkDone = false
let newChatId = null
const t0 = Date.now()
while (Date.now() - t0 < 15 * 60 * 1000) {
  const s = await state()
  const dots = await run(`!!document.querySelector('.chat-dots')`)
  if (!dots && s.ai >= 1 && (s.lastAi || '').length > 300) { epilogue = s.lastAi }
  // once the app switches to the new story, msgs reset and the opening appears
  if (epilogue && !s.fate?.length && s.ai >= 1 && (await aiTexts()).length > 0) {
    // check for the new chat
    const chats = await idb(`const chats = await get('wupi.chats.v1'); return chats.map(c => ({ id: c.id, updated: c.updatedAt }))`)
    const sorted = chats.sort((a, b) => a.updated - b.updated)
    const newest = sorted[sorted.length - 1]
    if (newest.id !== CID) { newChatId = newest.id; forkDone = true; break }
  }
  await sleep(3000)
}
await ck('F-epilogue', { head: (epilogue || '').slice(0, 500), len: (epilogue || '').length, forkDone, newChatId })
await shot('r3-pf-newlife-opening')
if (!forkDone) { console.log('FORK NOT DETECTED'); process.exit(3) }

fs.writeFileSync(`${OUT}/newchat.txt`, newChatId)
const NEW = newChatId
// fork checks
const forkLocs = await q(NEW, 'SELECT l.id, l.name, l.kind, l.parent_id FROM locations l ORDER BY l.name')
const names = {}
for (const l of forkLocs) names[l.name] = (names[l.name] || 0) + 1
const dups = Object.entries(names).filter(([n, c]) => c > 1)
await ck('F-fork', {
  dupLocationNames: dups,
  clock: await q(NEW, "SELECT value FROM meta WHERE key='clock'"),
  sefa: await q(NEW, "SELECT id, name, kind, alive FROM entities WHERE name LIKE '%Sefa%'"),
  newPlayer: await q(NEW, "SELECT id, name, kind, location_id FROM entities WHERE kind='player'"),
  memoriesOfSefa: await q(NEW, "SELECT m.entity_id, e.name, substr(m.text, 1, 80) AS t FROM npc_memories m JOIN entities e ON e.id = m.entity_id WHERE m.text LIKE '%Sefa%' LIMIT 8"),
  sefaItems: await q(NEW, "SELECT i.id, i.name, i.owner_id, i.location_id FROM items i WHERE i.location_id = 5 ORDER BY i.id LIMIT 12"),
  meta: await q(NEW, "SELECT key, substr(value, 1, 120) AS v FROM meta WHERE key IN ('opening','legacy','prev_name') OR key LIKE '%legacy%' OR key LIKE '%life%'"),
  storiesWithCard: await idb(`const chats = await get('wupi.chats.v1'); const cards = await get('wupi.cards.v1'); const t = cards.find(c => c.name === 'Tarnwick'); return chats.filter(c => c.cardId === t.id).map(c => c.id)`),
})
console.log('NEW CHAT ID', NEW)
console.log('PHASE F DONE')
process.exit(0)
