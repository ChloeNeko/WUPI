// Undo test v2: delete the last 3 player turns (B12 round, B13 ask crews, B14 sleep) and verify the world rewinds.
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, playerTexts, clickOnce, newLog, OUT } from './h3.mjs'
import { devLines, whereIs } from './h3.mjs'
import { q, money, inv, clock, ledger, safe } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }
const snap = async () => ({
  where: whereIs(CID),
  player: (await q(CID, "SELECT id, name, location_id, tier, health, stamina, alive FROM entities WHERE kind='player'"))[0],
  money: (await money(CID)).filter(m => m.owner_id === 1),
  inv: (await inv(CID)).filter(i => i.owner_id === 1).map(i => i.name),
  memN: (await q(CID, 'SELECT COUNT(*) AS n FROM npc_memories'))[0],
  threads: await q(CID, 'SELECT id, kind, text, status FROM threads ORDER BY id'),
  facts: await q(CID, 'SELECT rowid, at, kind, summary FROM facts ORDER BY rowid DESC LIMIT 6'),
  clock: await clock(CID),
  ledgerN: safe(await ledger(CID)).length,
})

await connect()
const pre = await snap()
const playersPre = (await playerTexts()).length
await ck('UNDO2-pre', { ...pre, playerMsgs: playersPre, last3: (await playerTexts()).slice(-3).map(t => t.slice(0, 60)) })
await shot('r3-undo2-before')

const CLICK_DELETE_TARGET = `(() => {
  const msgs = [...document.querySelectorAll('.chat-msg')];
  const players = msgs.filter(m => m.classList.contains('chat-player'));
  if (players.length < 4) return 'few:' + players.length;
  const target = players[players.length - 4];
  target.scrollIntoView({ block: 'center' });
  const btn = target.querySelector('button[aria-label="Delete"]');
  if (!btn) return 'no delete btn';
  btn.click();
  return 'clicked';
})()`
let d1 = ''
for (let attempt = 0; attempt < 10; attempt++) {
  d1 = await run(CLICK_DELETE_TARGET)
  if (d1 === 'clicked') break
  await sleep(1500)
}
await sleep(1400)
await shot('r3-undo2-dialog')
// the confirm dialog says "Delete This and Everything Below?"; click ITS delete button
const d2 = await run(`(() => {
  const holder = [...document.querySelectorAll('*')].find(e => e.children.length === 0 && /Delete This and Everything Below/i.test(e.textContent || ''));
  if (!holder) return 'no dialog text found';
  const dlg = holder.closest('.glass-strong, [role="dialog"], .chat-del') || document.body;
  const btn = [...dlg.querySelectorAll('button')].find(b => (b.getAttribute('aria-label') || '') === 'Delete');
  if (!btn) return 'dialog found, no delete button';
  btn.click();
  return 'confirmed';
})()`)
await sleep(3500)
const post = await snap()
const playersPost = (await playerTexts()).length
await ck('UNDO2-post', { d1, d2, ...post, playerMsgs: playersPost, aiMsgs: (await aiTexts()).length })
await shot('r3-undo2-after')
console.log('UNDO TEST V2 DONE')
process.exit(0)
