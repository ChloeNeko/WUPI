// Phase F: the death we keep, then New Life (ONE click on the fate card).
// Deliberately walk into the fight at the toll house; die; New Life as Tansy Grebe.
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, playerTexts, clickOnce, tryClick, idb, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, whereIs } from './h3.mjs'
import { q, money, inv, clock } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }

await connect()
// F01: walk into the death. Straight at the toll house, no caution.
let r = await timedTurn("I've had enough of hiding. I march along the quay to the toll house stairs, walk straight up to the Gaffman waiting there, and tell him to his face that Vetch's fees are done on this quay, and so is he.", 'F01-deliberate', log, () => CID)
await ck('F01', { fate: r.fate ?? null, replyHead: (r.reply || '').slice(0, 250), where: whereIs(CID) })

// if not dead yet, keep swinging until the fate card shows
for (let i = 2; i <= 5 && !(await state()).fate?.length; i++) {
  r = await timedTurn("I stay in the fight and keep swinging at him with everything I have.", 'F0' + i + '-keepfighting', log, () => CID)
  await ck('F0' + i, { fate: r.fate ?? null, replyHead: (r.reply || '').slice(0, 200), where: whereIs(CID) })
  if (r.timedOut) process.exit(2)
}
await shot('r3-pf-fate-kept')
const deadSnap = { where: whereIs(CID), player: (await q(CID, "SELECT health, alive, location_id FROM entities WHERE kind='player'"))[0], droppedAtToll: await q(CID, "SELECT i.id, i.name, i.owner_id, i.location_id FROM items i WHERE i.location_id = 5 OR i.name LIKE '%coins%'") }
await ck('F-dead-state', deadSnap)

// ONE CLICK on New Life
await clickOnce(`document.querySelector('.chat-fate-btn.is-life')`, 'New Life (ONE click)')
await sleep(3000)
await shot('r3-pf-life-menu')
// who to play: Tansy Grebe
await tryClick(`[...document.querySelectorAll('.chat-life-menu .menu-item')].find(m => m.textContent.includes('Tansy Grebe'))`, 'pick Tansy Grebe')

// the epilogue: wait for it to finish (long). Watch messages + busy.
let epilogue = null
for (let i = 0; i < 240; i++) {
  const s = await state()
  const dots = await run(`!!document.querySelector('.chat-dots')`)
  if (!dots && s.ai >= 1 && (s.lastAi || '').length > 200 && !s.busy) {
    // settled; is the last message an epilogue (fate gone)?
    if (!s.fate?.length) { epilogue = s.lastAi; break }
  }
  await sleep(2500)
}
await ck('F-epilogue', { head: (epilogue || '').slice(0, 400), len: (epilogue || '').length, fate: (await state()).fate })
await shot('r3-pf-epilogue')

// the new story should exist now; find it (new chat id, different from CID)
const chats = await idb(`const chats = await get('wupi.chats.v1'); return chats.map(c => ({ id: c.id, cardId: c.cardId, updated: c.updatedAt }))`)
const cardsNow = await idb(`return (await get('wupi.cards.v1')).map(c => ({ id: c.id, name: c.name }))`)
const tarnwick = cardsNow.find(c => c.name === 'Tarnwick')
const storyChats = chats.filter(c => c.cardId === tarnwick.id).sort((a, b) => a.updated - b.updated)
await ck('F-stories', { count: storyChats.length, ids: storyChats.map(c => c.id), oldId: CID })
fs.writeFileSync(`${OUT}/newchat.txt`, storyChats[storyChats.length - 1].id)
const NEW = storyChats[storyChats.length - 1].id

// verify the fork: places reused, no duplicate town/inn names; Sefa history; skip length
const forkLocs = await q(NEW, 'SELECT l.id, l.name, l.kind, l.parent_id FROM locations l ORDER BY l.name')
const names = {}
for (const l of forkLocs) names[l.name] = (names[l.name] || 0) + 1
const dups = Object.entries(names).filter(([n, c]) => c > 1)
const newClock = await q(NEW, "SELECT value FROM meta WHERE key='clock'")
const sefa = await q(NEW, "SELECT id, name, kind, alive FROM entities WHERE name LIKE '%Sefa%'")
const playerNew = await q(NEW, "SELECT id, name, kind, location_id FROM entities WHERE kind='player'")
const brunaMem = await q(NEW, "SELECT m.entity_id, e.name, m.text FROM npc_memories m JOIN entities e ON e.id = m.entity_id WHERE m.text LIKE '%Sefa%' OR m.text LIKE '%Rook%' LIMIT 6")
await ck('F-fork', { dupLocationNames: dups, clock: newClock, sefa: sefa, newPlayer: playerNew, brunaRemembers: brunaMem, locCount: forkLocs.length })
await shot('r3-pf-newlife-opening')
console.log('NEW CHAT ID', NEW)
console.log('PHASE F DONE')
process.exit(0)
