// Delete the wedged B04 message (newest, player's; needs confirm click) and resend the words fresh.
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, whereIs } from './h3.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 500)) }

await connect()
const before = await state()
// newest message is a player message: Delete button on hover, second click confirms
const d1 = await run(`(() => {
  const msgs = [...document.querySelectorAll('.chat-msg')];
  const last = msgs[msgs.length - 1];
  if (!last || !last.classList.contains('chat-player')) return 'last is not player: ' + (last ? last.className : 'none');
  const btn = last.querySelector('button[aria-label="Delete"]');
  if (!btn) return 'no delete btn';
  btn.click(); return 'clicked';
})()`)
await sleep(900)
const d2 = await run(`(() => {
  const msgs = [...document.querySelectorAll('.chat-msg')];
  const last = msgs[msgs.length - 1];
  const btn = last && last.querySelector('button[aria-label="Delete"]');
  if (!btn) return 'no btn for confirm';
  btn.click(); return 'confirmed';
})()`)
await sleep(2500)
const after = await state()
await ck('B04-wedged-delete', { d1, d2, before: { msgs: before.msgs, player: before.player, ai: before.ai }, after: { msgs: after.msgs, player: after.player, ai: after.ai } })

// resend fresh as B04b
const r = await timedTurn("I ask Bruna straight out what Mab Vetch holds over her, and whether it's about her brother Tam.", 'B04b', log, () => CID)
await ck('B04b-recovered', { replyHead: (r.reply || '').slice(0, 220), where: whereIs(CID), engine: devLines() })
await shot('r3-pb-b04b-recovered')
console.log('B04 RECOVERED')
process.exit(0)
