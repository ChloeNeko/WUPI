// Reopen the story after restart; deal with the wedged B04 message.
import fs from 'node:fs'
import { connect, run, idb, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT } from './h3.mjs'
import { devLines, whereIs } from './h3.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 600)) }

await connect()
await sleep(2000)
await shot('r3-reopen-home')
// Continue opens the newest story
const cont = await run(`(() => { const b = [...document.querySelectorAll('button, [role="button"], a')].find(e => /Continue/i.test(e.getAttribute('aria-label') || '') || /Continue/i.test((e.textContent || '').slice(0, 40))); return b ? (b.click(), 'clicked') : 'not found: ' + document.body.innerText.slice(0, 200) })()`)
console.log('continue:', cont)
await sleep(4000)
let s = await state()
for (let i = 0; i < 60 && s.ai < 1; i++) { s = await state(); await sleep(2000) }
await shot('r3-reopen-story')
await ck('reopen', { cont, msgs: s.msgs, ai: s.ai, player: s.player, busy: s.busy, fate: s.fate, err: s.err, hasRecap: await run(`!!document.querySelector('.chat-recap')`), recapText: (await run(`document.querySelector('.chat-recap')?.innerText?.slice(0, 300) || null`)), lastIs: s.lastAi ? 'ai' : 'none', boxHead: s.box })
console.log('REOPEN DONE')
process.exit(0)
