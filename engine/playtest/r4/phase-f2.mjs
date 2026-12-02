// Round 4 Phase F2: recap check on the live story (Ruth) and the finished one (Senna),
// then Ruth's death -> Give Up (double click) -> epilogue -> afterword. node r4/phase-f2.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT, devLines, whereIs } from './h4.mjs'
import { q } from './db.mjs'

const NEWCID = fs.readFileSync(`${OUT}/newchatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }
await connect()

const navHome = async () => {
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await clickOnce(`document.querySelector('nav.hub button[aria-label="Home"]')`, 'nav Home')
  await sleep(1200)
}

// ---------- 1. live story recap (Ruth) ----------
await navHome()
await clickOnce(`document.querySelector('button[aria-label="Continue"]')`, 'open newest story (Ruth)')
await sleep(4000)
let recap = null
for (let i = 0; i < 30; i++) {
  const r = await run(`(() => { const e = document.querySelector('.chat-recap'); return e ? e.innerText : null })()`)
  if (r) { recap = r; break }
  await sleep(1500)
}
await ck('F2-recap-live', { recap: recap ? recap.slice(0, 900) : null, hasCard: !!recap, msgs: (await state()).msgs })
await shot('r4-f2-recap-live')

// ---------- 2. finished story recap (Senna, after New Life) ----------
await navHome()
// Saves page: open Senna's story (the older Marrowick one)
await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
await sleep(600)
await clickOnce(`document.querySelector('nav.hub button[aria-label="Saves"]')`, 'nav Saves')
await sleep(1500)
await shot('r4-f2-saves')
const opened = await run(`(() => {
  const arts = [...document.querySelectorAll('.art-wrap, article, [class*="save"]')];
  const target = arts.find(a => (a.textContent || '').includes('Senna'));
  if (!target) return 'no Senna entry';
  const btn = target.querySelector('button') || target;
  btn.click(); return 'ok';
})()`)
await sleep(4500)
let recap2 = null
for (let i = 0; i < 30; i++) {
  const r = await run(`(() => { const e = document.querySelector('.chat-recap'); return e ? e.innerText : null })()`)
  if (r) { recap2 = r; break }
  await sleep(1500)
}
const stSenna = await state()
await ck('F2-recap-finished', { opened, recap: recap2 ? recap2.slice(0, 900) : null, hasCard: !!recap2, msgs: stSenna.msgs, lastAi: (stSenna.lastAi || '').slice(0, 120) })
await shot('r4-f2-recap-finished')

// ---------- 3. back to Ruth; death; Give Up double click ----------
await navHome()
await clickOnce(`document.querySelector('button[aria-label="Continue"]')`, 'open newest story (Ruth) again')
await sleep(3000)
const preDeath = await whereIs(NEWCID)
await run(`window.__wupiDevKill()`)
let fate = null
for (let i = 0; i < 60; i++) { const s = await state(); if (s.fate?.length) { fate = s.fate; break }; await sleep(1500) }
await sleep(2000)
await ck('F2-ruth-fate', { fate, preDeath, hp: await q(NEWCID, "SELECT health, alive FROM entities WHERE kind='player'") })
await shot('r4-f2-ruth-fate')

// Give Up, clicked twice 40ms apart: exactly one epilogue must run
const dbl = await run(`(() => {
  const b = [...document.querySelectorAll('.chat-fate-btn')].find(x => (x.textContent || '').includes('Give Up'));
  if (!b) return 'no button';
  b.click();
  setTimeout(() => b.click(), 40);
  return 'clicked twice';
})()`)
fs.appendFileSync(`${OUT}/clicks.log`, `${new Date().toISOString()} CLICK GiveUp x2 (40ms apart) :: fate card\n`)
// epilogue streams then afterword mode
let epi = null
const t0 = Date.now()
while (Date.now() - t0 < 420000) {
  const s = await state()
  const texts = await aiTexts()
  if (!s.busy && texts.length && (texts[texts.length - 1] || '').length > 400 && !s.fate?.length) { epi = texts[texts.length - 1]; break }
  await sleep(3000)
}
await sleep(3000)
await ck('F2-giveup', { dbl, epiLen: epi?.length, epiHead: epi?.slice(0, 350), preDeathLoc: preDeath?.loc, engine: devLines().slice(-10) })
await shot('r4-f2-giveup-epilogue')

// afterword: ask one question
import { timedTurn } from './h4.mjs'
if (epi) {
  const r = await timedTurn("What became of the Pale Queen's cargo in the end, and does the light on the Widow's Tooth ever get named?", 'F2-afterword', log, () => NEWCID)
  await ck('F2-afterword-check', { replyHead: (r.reply || '').slice(0, 300), fate: r.fate ?? null })
}
console.log('PHASE F2 DONE')
process.exit(0)
