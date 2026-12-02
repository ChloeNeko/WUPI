// Phase E: Try Again after the death. One click. Verify the rewind:
// messages, player health/location, coins, items, the box holding the fatal words.
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, playerTexts, clickOnce, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, whereIs } from './h3.mjs'
import { q, money, inv, clock } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }
const snap = async () => ({
  where: whereIs(CID),
  player: (await q(CID, "SELECT health, stamina, alive, location_id FROM entities WHERE kind='player'"))[0],
  money: (await money(CID)).filter(m => m.owner_id === 1),
  inv: (await inv(CID)).filter(i => i.owner_id === 1).map(i => i.name),
  gaff1: (await q(CID, "SELECT health, alive, hostile, aware, location_id FROM entities WHERE id = 2"))[0],
  checkpoints: await q(CID, 'SELECT id, reason FROM checkpoints'),
  clock: await clock(CID),
})

await connect()
const dead = await snap()
const fatePre = await state()
await shot('r3-pe-fate-card')
await ck('E-pre', { ...dead, fate: fatePre.fate, aiMsgs: fatePre.ai, playerMsgs: fatePre.player })

// ONE click on Try Again
await clickOnce(`document.querySelector('.chat-fate-btn:not(.is-life)')`, 'Try Again (first non-life fate button)')
await sleep(5000)
const after = await state()
const rewound = await snap()
await shot('r3-pe-after-try-again')
await ck('E-post', { ...rewound, box: after.box, aiMsgs: after.ai, playerMsgs: after.player, fate: after.fate, err: after.err })

// Verify the box holds the fatal move, then CHANGE the words and send something safe
const boxHead = (after.box || '').slice(0, 90)
await ck('E-box', { boxLen: (after.box || '').length, boxHead })
const safe = "I stay on the quay and ask one of the pilots by the north stair to point out the Kittiwake from here, keeping well clear of the toll house and anyone with a gaff hook."
const r = await timedTurn(safe, 'E01-avoid-death', log, () => CID)
await ck('E01-after', { replyHead: (r.reply || '').slice(0, 200), ...await snap() })
await shot('r3-pe-alive-again')
console.log('PHASE E TRY AGAIN DONE')
process.exit(0)
