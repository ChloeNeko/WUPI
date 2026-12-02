// Round 3: start THE one story. Marrowick world card, played as Senna Vale.
// One click per action, all logged. node r4/start.mjs
import fs from 'node:fs'
import { spawnSync } from 'node:child_process'
import { connect, run, idb, sleep, shot, state, aiTexts, clickOnce, newLog, OUT } from './h4.mjs'
import { devLines, sqlq, playerRow, whereIs, ledgerRows } from './h4.mjs'

const log = newLog('r3-transcript')
const ck = (label, obj) => { log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 400)) }

await connect()
await sleep(500)

// wake the hub, go to Cards
await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
await sleep(600)
await clickOnce(`document.querySelector('nav.hub button[aria-label="Cards"]')`, 'nav Cards')
await sleep(1000)
await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
await sleep(600)
await shot('r3-cards-page')

// Play on the Marrowick card (hover reveals it; the click expression also mouseovers)
await clickOnce(`[...document.querySelectorAll('button[aria-label="Play"]')].find(b => { const w = b.closest('.art-wrap'); return w && (w.querySelector('span.truncate')?.textContent || '').trim() === 'Marrowick' })`, 'Play Marrowick')
await sleep(1200)
// who to play as: Senna Vale
await clickOnce(`[...document.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Senna Vale'))`, 'pick player Senna Vale')

// story setup: opening builds (Crafter + Cartographer)
let opened = false
for (let i = 0; i < 240; i++) {
  const s = await state()
  if (!s.busy && s.ai >= 1 && (s.lastAi || '').length > 40) { opened = true; break }
  await sleep(2000)
}
if (!opened) { console.log('NO OPENING'); await shot('r3-no-opening'); process.exit(2) }
await sleep(3000)

const cards = await idb(`return (await get('wupi.cards.v1'))`)
const worldCard = cards.find(c => c.name === 'Marrowick')
const chatId = await idb(`const chats = await get('wupi.chats.v1'); const cs = chats.filter(c => c.cardId === '${worldCard.id}'); cs.sort((a,b)=>a.updatedAt-b.updatedAt); return cs[cs.length-1].id`)
fs.writeFileSync(`${OUT}/chatid.txt`, chatId)
console.log('CHAT ID', chatId)

const opening = (await aiTexts())[0]
log.push({ label: 'opening', reply: opening, engine: devLines(true) })
fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
await shot('r3-open')

ck('opening-db', {
  where: whereIs(chatId),
  player: playerRow(chatId),
  ledger: ledgerRows(chatId),
  items: sqlq(chatId, 'SELECT id, name, quantity, owner_id, location_id FROM items ORDER BY id'),
  meta: sqlq(chatId, "SELECT key, value FROM meta WHERE key IN ('now','opening','currencies','survival')"),
  entities: sqlq(chatId, 'SELECT id, name, kind, location_id, tier, alive FROM entities ORDER BY id'),
})
console.log('OPENING TEXT:\n' + opening)
process.exit(0)
