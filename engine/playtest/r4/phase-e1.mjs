// Round 4 Phase E1: the fate card. Double-click Try Again (<100ms apart) -> exactly one run.
// Verify rewind (B5/B16) and the fatal move back in the box (B15). node r4/phase-e1.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, newLog, OUT, devLines, whereIs, waitIdle } from './h4.mjs'
import { q, clock as clockA } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }
await connect()

await waitIdle(0, 180000)
const pre = await state()
await ck('E1-pre', { state: pre, where: whereIs(CID), health: await q(CID, "SELECT health, stamina, alive, location_id FROM entities WHERE kind='player'"), checkpoints: await q(CID, 'SELECT * FROM checkpoints'), clock: await clockA(CID) })
await shot('r4-e1-fate-card')

// double click Try Again: two clicks ~40ms apart
const dbl = await run(`(() => {
  const b = [...document.querySelectorAll('.chat-fate-btn')].find(x => (x.textContent || '').includes('Try Again'));
  if (!b) return 'no button';
  b.click();
  setTimeout(() => b.click(), 40);
  return 'clicked twice';
})()`)
fs.appendFileSync(`${OUT}/clicks.log`, `${new Date().toISOString()} CLICK TryAgain x2 (40ms apart) :: fate card\n`)
console.log('double clicked Try Again')

// wait for the rewind to settle: fate gone, box holds the fatal move
const t0 = Date.now()
let result = null
while (Date.now() - t0 < 120000) {
  const s = await state()
  if (!s.fate?.length && !s.busy) { result = { rewound: true, after: Math.round((Date.now() - t0) / 1000) + 's', st: s }; break }
  await sleep(2000)
}
if (!result) result = { rewound: false, st: await state() }
await sleep(3500)
const post = {
  state: result.st,
  where: whereIs(CID),
  health: await q(CID, "SELECT health, stamina, alive, location_id FROM entities WHERE kind='player'"),
  checkpoints: await q(CID, 'SELECT * FROM checkpoints'),
  clock: await clockA(CID),
  lastPlayerText: await run(`document.querySelector('.chat-player:last-of-type .chat-text')?.innerText ?? null`),
}
const eng = devLines()
await ck('E1-tryagain', { dbl, result, post, engine: eng.slice(-16) })
await shot('r4-e1-after-tryagain')
console.log('E1 DONE')
process.exit(0)
