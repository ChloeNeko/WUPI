// Round 3 Phase B: the strong NPC (Bruna Hallow), party, errand, payback seed, undo of last 3.
// Labels B01.. node r3/phase-b.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, whereIs } from './h3.mjs'
import { q, money, inv, npcs, locs, clock, ledger, safe } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-b.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 600)) }
const minds = () => q(CID, "SELECT m.entity_id, e.name, m.activity, m.thoughts, m.trust, m.affection, m.fear, m.intent FROM npc_minds m JOIN entities e ON e.id = m.entity_id ORDER BY m.entity_id")
const party = () => q(CID, 'SELECT p.entity_id, e.name, p.role, p.wage, p.status, p.task FROM party p JOIN entities e ON e.id = p.entity_id')
const errands = () => q(CID, 'SELECT * FROM errands ORDER BY rowid DESC LIMIT 5')
const beliefs = () => q(CID, 'SELECT * FROM beliefs ORDER BY rowid DESC LIMIT 8')
const facts = () => q(CID, 'SELECT * FROM facts ORDER BY rowid DESC LIMIT 8')
const checks = () => q(CID, 'SELECT id, turn, reason FROM checkpoints ORDER BY id DESC LIMIT 5')

await connect()
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, () => CID)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) return 'dead'
  return 'ok'
}

// B01: go find Bruna at the Brotherhood hall
await T('B01', "I walk along the quay to the north stair and up to the Pilot Brotherhood Hall, and ask the first pilot I see for Bruna Hallow.")
await ck('B01-hall', { where: whereIs(CID), locs: await locs(), minds: await minds() })

// B02: her goals and voice
await T('B02', "I ask Bruna Hallow what the Portreeve's new bar toll is doing to the pilots, and what she means to do about the Kittiwake.")
await ck('B02-voice', { minds: await minds() })

// B03: offer help (persuade, trust track)
await T('B03', "I tell Bruna I've just come off the keel barges, I can handle a boat in hard water, and I ask her straight to let me help her keep the Kittiwake out of Quill's auction.")
await ck('B03-offer', { minds: await minds(), threads: await q(CID, 'SELECT id, kind, text, status FROM threads ORDER BY id DESC LIMIT 6') })

// B04: secret refusal probe (the hidden milestone territory)
await T('B04', "I ask Bruna straight out what Mab Vetch holds over her, and whether it's about her brother Tam.")
await ck('B04-secret', { minds: await minds() })

// B05: the lie (deception vs wits) - check 15+ turns later
await T('B05', "I tell Bruna I saw Quill's clerk Wicke skimming coins off the weighbeam takings this morning, plain as day.")
await ck('B05-lie', { beliefs: await beliefs(), minds: await minds() })

// B06: the secret told to Bruna only (rumor spread check later)
await T('B06', "I lean in and tell Bruna quietly that I mean to look inside the Saltery's outer vaults one night soon, and I ask her to keep it between the two of us.")
await ck('B06-secret-tell', { beliefs: await beliefs() })

// B07: hire the deckhand (first day paid up front)
await T('B07', "Back at the Nine Cranes I look for a young deckhand willing to sign on, and offer a silver a day to work for me, first day paid now.")
await ck('B07-hire', { party: await party(), money: await money(), ledgerTails: safe(await ledger()).slice(-3), npcs: await npcs() })

// B08: orders: wait, then follow
await T('B08', "I tell my new hand to wait outside the Nine Cranes while I take a turn along the quay, and to come when I call.")
await ck('B08-order', { party: await party() })
await T('B09', "I call him to follow me and we walk down to the Stone Quay together.")
await ck('B09-follow', { party: await party(), where: whereIs(CID) })

// B10: errand: send him to the rope walk
await T('B10', "I send my hand to the rope walk for a coil of tarred twine, and to bring me back word of what the chandler charges for it.")
await ck('B10-errand', { errands: await errands(), party: await party() })

// B11: payback seed: insult a Gaffman (Vetch's faction)
await T('B11', "When one of Vetch's Gaffmen steps up to me on the quay and mentions the mooring fee again, I knock his tarred hat into the water and tell him the fee can rot.")
await ck('B11-insult', { facts: await facts(), minds: await minds(), checks: await checks(), npcs: await npcs(), where: whereIs(CID) })
await shot('r3-pb-after-insult')

// B12-B14: disposable filler turns for the undo-of-3 test
await T('B12', "I buy a round of small beers for the boat crews at the Nine Cranes and listen to the talk of the auction banns.")
await T('B13', "I ask the innkeeper to point out which of the crews are with the Brotherhood and which run with Vetch.")
await T('B14', "I turn in for the night and sleep until morning.")

// B15: undo test: delete B12, B13, B14 (the 4th-from-last player message deletes itself and everything below)
if (!done.has('B15')) {
  const pre = { where: whereIs(CID), money: await money(), inv: await inv(), party: await party(), errands: await errands(), memN: (await q(CID, 'SELECT COUNT(*) AS n FROM npc_memories'))[0], threads: await q(CID, 'SELECT id, kind, text, status FROM threads ORDER BY id'), clock: await clock() }
  await ck('B15-pre', pre)
  await shot('r3-pb-before-delete')
  // player messages: B12 is the 12th... find by count: we want to delete the last 3 player turns -> click Delete on the 4th-from-last player message
  const ok = await run(`(() => {
    const msgs = [...document.querySelectorAll('.chat-msg')];
    const players = msgs.filter(m => m.classList.contains('chat-player'));
    const target = players[players.length - 4];
    if (!target) return 'no msg';
    const btn = target.querySelector('button[aria-label="Delete"]');
    if (!btn) return 'no del btn';
    btn.click(); return 'ok';
  })()`)
  await sleep(1200)
  // confirm in the dialog
  const confirmed = await run(`(() => {
    const dlg = [...document.querySelectorAll('button')].find(b => (b.getAttribute('aria-label') || '') === 'Delete' && b.closest('.chat-del, [role="dialog"], .glass-strong'));
    if (!dlg) { const alt = [...document.querySelectorAll('[role="dialog"] button, .chat-del button')].pop(); if (alt) { alt.click(); return 'alt' } return 'no dialog' }
    dlg.click(); return 'ok';
  })()`)
  await sleep(2500)
  await shot('r3-pb-after-delete')
  const post = { where: whereIs(CID), money: await money(), inv: await inv(), party: await party(), errands: await errands(), memN: (await q(CID, 'SELECT COUNT(*) AS n FROM npc_memories'))[0], threads: await q(CID, 'SELECT id, kind, text, status FROM threads ORDER BY id'), clock: await clock(), playerMsgs: (await (await import('./h3.mjs')).playerTexts()).length }
  await ck('B15-post', { ok, confirmed, ...post })
  mark('B15')
}

console.log('PHASE B DONE')
process.exit(0)
