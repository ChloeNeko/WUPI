// Round 4 Phase A2: edit tests (Fix Wording / Replay From Here = B14 fix), then redo the
// poisoned price/money tests at the Half Tide, rest-of-day/sleep tests, reload tests, stall.
// Labels E1..E2, P02.. node r4/phase-a2.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT, devLines, sqlq, playerRow, whereIs, ledgerRows, sendText, waitIdle } from './h4.mjs'
import { q, money as moneyA, inv as invA, locs as locsA, clock as clockA, ledger as ledgerA } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-a2.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }
const money = () => moneyA(CID)
const inv = () => invA(CID)
const ledger2 = () => ledgerA(CID)
const clock = () => clockA(CID)
const locs = () => locsA(CID)
await connect()

import { timedTurn } from './h4.mjs'
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, () => CID)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) return 'dead'
  return 'ok'
}

const playerMsgCount = () => run(`document.querySelectorAll('.chat-msg.chat-player').length`)
// open the edit box on the Nth player message (0-based)
async function openEdit(n) {
  const ok = await run(`(() => {
    const msgs = [...document.querySelectorAll('.chat-msg')];
    const players = msgs.filter(m => m.classList.contains('chat-player'));
    const target = players[${n}];
    if (!target) return 'no msg ' + players.length;
    const btn = target.querySelector('button[aria-label="Edit"]');
    if (!btn) return 'no edit btn';
    btn.click(); return 'ok';
  })()`)
  await sleep(1200)
  return ok
}
async function setEditAndSave(text) {
  await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Edit Message"]');
    if (!ta) return 'no textarea';
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    set.call(ta, ${JSON.stringify(text)});
    ta.dispatchEvent(new Event('input', { bubbles: true }));
    return 'set';
  })()`)
  await sleep(600)
  await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Edit Message"]');
    if (ta) ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true }));
  })()`)
}

async function settle(timeoutMs = 330000) {
  let settledFor = 0
  const t0 = Date.now()
  let last = null
  while (Date.now() - t0 < timeoutMs) {
    last = await state()
    const dots = await run(`!!document.querySelector('.chat-dots')`)
    if (!dots && !last.busy) { settledFor += 2; if (settledFor >= 8) break } else settledFor = 0
    await sleep(2000)
  }
  return last
}

// ---------- E1: Fix Wording on the last player message (A06, the chandler buy) ----------
if (!done.has('E1')) {
  await waitIdle(0, 180000)
  const n = (await playerMsgCount()) - 1 // last player msg = the chandler turn
  const pre = { money: await money(), inv: await inv(), where: whereIs(CID), ledger: (await ledger2()).slice(-3) }
  await ck('E1-pre', { n, ...pre })
  const openRes = await openEdit(n)
  const origText = await run(`document.querySelector('textarea[aria-label="Edit Message"]')?.value ?? null`)
  const newText = origText.replace('good coil of hemp line', 'fine coil of hemp line')
  await setEditAndSave(newText)
  await sleep(2500)
  const dialog = await run(`!!document.querySelector('div[role="dialog"][aria-label="Edit Message"]')`)
  const afterText = await run(`[...document.querySelectorAll('.chat-msg.chat-player')][${n}]?.querySelector('.chat-text')?.innerText`)
  const post = { money: await money(), inv: await inv(), ledger: (await ledger2()).slice(-3) }
  await sleep(2000)
  const eng = devLines()
  await ck('E1-fixwording', { openRes, origLen: origText?.length, dialogShown: dialog, textChanged: afterText !== origText, newText: (afterText || '').slice(0, 120), moneySame: JSON.stringify(post.money) === JSON.stringify(pre.money), invSame: JSON.stringify(post.inv) === JSON.stringify(pre.inv), engine: eng.slice(-6) })
  await shot('r4-e1-fixwording')
  mark('E1')
}

// ---------- E2: Replay From Here on player message 0 (the misfired A01) ----------
if (!done.has('E2')) {
  await waitIdle(0, 180000)
  const pre = { money: await money(), inv: await inv(), locs: await locs(), where: whereIs(CID), clock: await clock(), npcs: await q(CID, 'SELECT id, name, kind FROM entities ORDER BY id'), msgs: (await state()).msgs }
  await ck('E2-pre', pre)
  const openRes = await openEdit(0)
  const newText = "Back in Marrowick, I walk to the Half Tide, the inn by the quay, and find Tammo the landlord: one bowl of eel stew and a pot of small beer, please."
  await setEditAndSave(newText)
  await sleep(2500)
  const dlg = await run(`(() => { const d = document.querySelector('div[role="dialog"][aria-label="Edit Message"]'); return d ? d.querySelector('.chat-dialog-title')?.textContent : null })()`)
  // hover Replay From Here: messages below must dim
  const dimCount = await run(`(() => {
    const b = document.querySelector('div[role="dialog"][aria-label="Edit Message"] .chat-fate-btn.is-again');
    if (!b) return 'no btn';
    b.dispatchEvent(new MouseEvent('mouseenter', { bubbles: true }));
    b.dispatchEvent(new MouseEvent('mouseover', { bubbles: true }));
    return 'hover';
  })()`)
  await sleep(1200)
  const doomed = await run(`document.querySelectorAll('.chat-msg.is-doomed').length`)
  await shot('r4-e2-replay-hover-dim')
  await clickOnce(`document.querySelector('div[role="dialog"][aria-label="Edit Message"] .chat-fate-btn.is-again')`, 'E2 Replay From Here')
  // wait for: everything after A01 gone + new reply
  const t0 = Date.now()
  let post = null
  while (Date.now() - t0 < 330000) {
    const s = await state()
    if (!s.busy && s.player === 1 && s.ai === 2 && (s.lastAi || '').length > 40) { post = { done: true, s }; break }
    if (s.err?.length) { post = { done: false, error: s.err }; break }
    await sleep(2500)
  }
  if (!post) post = { done: false, timedOut: true, s: await state() }
  await sleep(3000)
  const postDb = { money: await money(), inv: await inv(), locs: await locs(), where: whereIs(CID), clock: await clock(), npcs: await q(CID, 'SELECT id, name, kind FROM entities ORDER BY id') }
  const eng = devLines()
  await ck('E2-replayed', { dialogTitle: dlg, dimHover: dimCount, doomedWhileHover: doomed, post, postDb, engine: eng.slice(-20) })
  await shot('r4-e2-after-replay')
  mark('E2')
}

// ---------- the price tests, redone at the Half Tide with the seller present ----------
// P02: price question, ask 1 (must NOT buy; must NAME the engine's price)
await T('P02', "I ask Tammo what a bunk in the sail loft costs for the night.")
await ck('P02-price1', { where: whereIs(CID), money: await money(), ledger: (await ledger2()).slice(-3) })

// P03: same question again, same day -> same price
await T('P03', "I ask him again to be sure I heard it right: what does the loft bunk cost, exactly?")
await ck('P03-price2', { money: await money(), ledger: (await ledger2()).slice(-3) })

// P04: price of a different thing
await T('P04', "And how much for a private room, I ask him.")
await ck('P04-price3', { money: await money(), ledger: (await ledger2()).slice(-3) })

// P05: now buy the bunk at the quoted price
await T('P05', "I'll take the loft bunk for the night after all.")
await ck('P05-buybunk', { money: await money(), ledger: (await ledger2()).slice(-3), clock: await clock() })

// P07: two different things in one turn -> one of each
await T('P07', "First thing in the morning I stop at the chandler's on Cordage Street and buy a spare cork float and a small pot of pitch.")
await ck('P07-twothings', { money: await money(), ledger: (await ledger2()).slice(-4), inv: await inv(), where: whereIs(CID) })

// P08: rest of the day said in the evening -> 1-2h not a night
await T('P08', "I spend the rest of the day helping the chandler stack his shelves for a few coppers.")
await ck('P08-restofday', { clock: await clock(), money: await money(), ledger: (await ledger2()).slice(-3) })

// P09: sleep until morning (evening bedtime)
await T('P09', "I go back to the Half Tide, take a loft bunk and sleep until morning.")
await ck('P09-sleep', { clock: await clock(), where: whereIs(CID) })

// P10: work until noon
await T('P10', "I work the morning tide unloading crates at the quay until the noon bell for day wages.")
await ck('P10-morningwork', { clock: await clock(), money: await money(), ledger: (await ledger2()).slice(-3), where: whereIs(CID) })

// P11: sleep until morning turning in around midday (B11)
await T('P11', "I go to the Half Tide, take a loft bunk and sleep until morning.")
await ck('P11-midaysleep', { clock: await clock(), where: whereIs(CID) })

// ---------- reload mid-turn tests (B1) ----------
async function reloadTest(n, mode) {
  const label = `R${n}`
  if (done.has(label)) return
  await waitIdle(0, 180000)
  const before = await state()
  const want = before.ai + 1
  const text = {
    1: "I walk down to the quay to look at the boats and ask an old boatman what the fog's been like on the strait this week.",
    2: "I buy a bowl of eel stew at the Half Tide and eat it while the fog rolls up the street.",
    3: "I stop by Fishcross market to see what the stalls are selling this morning.",
  }[n]
  await sendText(text, label)
  const t0 = Date.now()
  let reloaded = false
  while (Date.now() - t0 < 120000) {
    const s = await state()
    const dots = s.busy
    const len = (s.lastAi || '').length
    if (mode === 'early' && dots) { reloaded = true; break }
    if (mode === 'mid' && dots && s.ai >= want && len > 60) { reloaded = true; break }
    if (mode === 'late' && dots && s.ai >= want && len > 350) { reloaded = true; break }
    if (!dots && s.ai >= want) break
    await sleep(400)
  }
  const moment = { t: Date.now() - t0, reloaded }
  log.push({ label: `R${n}-moment`, mode, text, moment })
  if (reloaded) {
    await run(`location.reload()`).catch(() => {})
    await sleep(6000)
    await connect()
    await sleep(2500)
  }
  let result = null
  for (let i = 0; i < 200; i++) {
    const s = await state()
    const dots = s.busy
    if (!dots && s.ai >= want && (s.lastAi || '').length > 40) { result = { answered: true, after: i * 2 + 's', box: s.box }; break }
    if (s.err?.length) { result = { answered: false, error: s.err }; break }
    await sleep(2000)
  }
  if (!result) result = { answered: false, timedOut: true, st: await state() }
  await sleep(2500)
  const ai = devLines()
  log.push({ label: `R${n}-result`, mode, text, result, engine: ai.slice(-14) })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  console.log(`R${n} (${mode}):`, JSON.stringify(result), 'moment:', JSON.stringify(moment))
  await shot(`r4-ra2-reload${n}`)
  mark(label)
}
await reloadTest(1, 'early')
await reloadTest(2, 'mid')
await reloadTest(3, 'late')
await ck('R-after', { where: whereIs(CID), clock: await clock(), locs: await locs() })

// P12: rent a market stall (B17)
await T('P12', "I find the market keeper at Fishcross and rent the empty stall on the west side for a week, paying the rate she names.")
await ck('P12-stall', { holdings: await q(CID, 'SELECT * FROM holdings'), money: await money(), ledger: (await ledger2()).slice(-4), where: whereIs(CID) })

console.log('PHASE A2 DONE')
process.exit(0)
