// Round 4 Phase E2b: finish the fight with the documented dev kill, then New Life (double click),
// pick Ruth Amble, wait for epilogue + fork + new opening. node r4/phase-e2b.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, newLog, OUT, devLines, whereIs, idb } from './h4.mjs'
import { q } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }
await connect()

const preDeath = { where: whereIs(CID), hp: await q(CID, "SELECT health, alive, location_id FROM entities WHERE kind='player'"), minds: await q(CID, "SELECT m.entity_id, e.name, m.trust, m.affection FROM npc_minds m JOIN entities e ON e.id=m.entity_id WHERE m.entity_id IN (30,31,36)"), hostile: await q(CID, "SELECT id, name, tier, hostile, aware, location_id FROM entities WHERE hostile=1 AND alive=1 ORDER BY id LIMIT 20") }
await ck('E2B-pre', preDeath)

// dev kill (documented dev build tool for the fate flow)
await run(`window.__wupiDevKill()`)
let fate = null
for (let i = 0; i < 60; i++) { const s = await state(); if (s.fate?.length) { fate = s.fate; break }; await sleep(1500) }
await sleep(2500)
await ck('E2B-fate', { fate, hp: await q(CID, "SELECT health, alive FROM entities WHERE kind='player'") })
await shot('r4-e2b-fate')

// New Life double click (~40ms apart): exactly one run must start
const preChats = await idb(`return (await get('wupi.chats.v1')).length`)
const dbl = await run(`(() => {
  const b = [...document.querySelectorAll('.chat-fate-btn')].find(x => (x.textContent || '').includes('New Life'));
  if (!b) return 'no button';
  b.click();
  setTimeout(() => b.click(), 40);
  return 'clicked twice';
})()`)
fs.appendFileSync(`${OUT}/clicks.log`, `${new Date().toISOString()} CLICK NewLife x2 (40ms apart) :: fate card\n`)
await sleep(2500)
// who to play: pick Ruth Amble
let picked = null
for (let i = 0; i < 40; i++) {
  const items = await run(`[...document.querySelectorAll('.menu-item')].map(m => m.textContent)`)
  if (items && items.some(t => (t || '').includes('Ruth Amble'))) { picked = items; break }
  await sleep(1000)
}
await shot('r4-e2b-lifemenu')
await ck('E2B-menu', { dbl, picked, preChats })
if (picked) {
  await clickOnce(`[...document.querySelectorAll('.menu-item')].find(m => (m.textContent || '').includes('Ruth Amble'))`, 'pick Ruth Amble')
}

// epilogue -> time skip -> fork -> new opening; capture the epilogue text as it streams
const t0 = Date.now()
let epilogueText = null
let opened = null
let pollLog = []
while (Date.now() - t0 < 600000) {
  const s = await state()
  const texts = await aiTexts()
  if (!s.busy && texts.length && (texts[texts.length - 1] || '').length > 400 && !epilogueText) epilogueText = texts[texts.length - 1]
  const chats = await idb(`return (await get('wupi.chats.v1'))`)
  if (chats.length > preChats) {
    const newest = chats.sort((a, b) => a.updatedAt - b.updatedAt)[chats.length - 1]
    if (!s.busy && (s.lastAi || '').length > 200 && newest.id !== '${CID}') { opened = { id: newest.id, chats: chats.length, s }; break }
  }
  if (s.err?.length) { pollLog.push({ err: s.err, at: Math.round((Date.now() - t0) / 1000) }); if (pollLog.length > 3) break }
  await sleep(3000)
}
await sleep(4000)
await ck('E2B-newlife', { epilogueLen: epilogueText?.length, epilogueHead: epilogueText?.slice(0, 400), opened, pollLog, engine: devLines().slice(-16) })
await shot('r4-e2b-newlife-open')

if (opened?.id) fs.writeFileSync(`${OUT}/newchatid.txt`, opened.id)
console.log('NEW CHAT', opened?.id)
console.log('PHASE E2B DONE')
process.exit(0)
