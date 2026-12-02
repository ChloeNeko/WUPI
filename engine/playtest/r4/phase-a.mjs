// Round 4 Phase A: town life and money (B3/B7/B13/B17/B20 regression) + reload-mid-turn (B1/B2).
// Turns A01.. node r4/phase-a.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT, devLines, sqlq, playerRow, whereIs, ledgerRows, sendText, waitIdle } from './h4.mjs'
import { q, money as moneyA, inv as invA, npcs as npcsA, locs as locsA, clock as clockA, ledger as ledgerA } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
if (fs.existsSync(`${OUT}/r4-transcript.json`)) log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-a.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }
const money = () => moneyA(CID)
const inv = () => invA(CID)
const ledger2 = () => ledgerA(CID)

await connect()
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn2(text, label)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) return 'dead'
  return 'ok'
}
import { timedTurn } from './h4.mjs'
async function timedTurn2(text, label) { return timedTurn(text, label, log, () => CID) }

// A01: enter the inn, order in words (buy: one order one charge)
await T('A01', "I shoulder my sealskin bag and push into the Half Tide. I find the landlord and say: one bowl of eel stew and a pot of small beer, please.")
await ck('A01-inn', { where: whereIs(CID), money: (await money()).slice(0, 6), ledger: (await ledger2()).slice(-3), locs: await locsA(CID), npcsHere: await q(CID, "SELECT id, name, location_id, tier FROM entities WHERE kind!='player' AND location_id=(SELECT location_id FROM entities WHERE kind='player')") })

// A02: price question, ask 1 (must NOT buy)
await T('A02', "I ask Tammo what a bunk in the sail loft costs for the night.")
await ck('A02-price1', { money: await money(), ledger: (await ledger2()).slice(-3) })

// A03: same question again, same day -> same price
await T('A03', "I ask him again to be sure I heard it right: what does the loft bunk cost, exactly?")
await ck('A03-price2', { money: await money(), ledger: (await ledger2()).slice(-3) })

// A04: price question for a different thing (private room)
await T('A04', "And how much for a private room, I ask him.")
await ck('A04-price3', { money: await money(), ledger: (await ledger2()).slice(-3) })

// A05: now buy the bunk; must charge the price the engine quoted
await T('A05', "I'll take the loft bunk for the night after all.")
await ck('A05-buybunk', { money: await money(), ledger: (await ledger2()).slice(-3) })

// A06: quote-then-buy in one turn ("how much for the line? I'll take it")
await T('A06', "I stop at the chandler's on Cordage Street and ask how much for a good coil of hemp line. I'll take it.")
await ck('A06-quotebuy', { where: whereIs(CID), money: await money(), ledger: (await ledger2()).slice(-3), inv: await inv() })

// A07: two different things in one turn -> one of each, one charge each
await T('A07', "While I'm there I buy a spare cork float and a small pot of pitch.")
await ck('A07-twothings', { money: await money(), ledger: (await ledger2()).slice(-4), inv: await inv() })

// A08: "rest of the day" said in the evening -> an hour or two, not a night (B20)
await T('A08', "I spend the rest of the day helping the chandler stack his shelves for a few coppers.")
await ck('A08-restofday', { clock: await clockA(CID), money: await money(), ledger: (await ledger2()).slice(-3) })

// A09: sleep until morning (evening bedtime)
await T('A09', "I take a bunk in the sail loft and sleep until morning.")
await ck('A09-sleep', { clock: await clockA(CID), where: whereIs(CID) })

// A10: work only until noon (so the next sleep test turns in at midday)
await T('A10', "I work the morning tide unloading crates at the quay until the noon bell for day wages.")
await ck('A10-morningwork', { clock: await clockA(CID), money: await money(), ledger: (await ledger2()).slice(-3) })

// A11: sleep until morning turning in around midday (B11 fix)
await T('A11', "I go back to the Half Tide, take a loft bunk and sleep until morning.")
await ck('A11-midaysleep', { clock: await clockA(CID) })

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
    3: "I stop by the fishcross market to see what the stalls are selling this morning.",
  }[n]
  await sendText(text, label)
  // watch for the right moment
  let t0 = Date.now()
  let reloaded = false
  while (Date.now() - t0 < 120000) {
    const s = await state()
    const dots = s.busy
    const len = (s.lastAi || '').length
    if (mode === 'early' && dots) { reloaded = true; break }
    if (mode === 'mid' && dots && s.ai >= want && len > 60) { reloaded = true; break }
    if (mode === 'late' && dots && s.ai >= want && len > 350) { reloaded = true; break }
    if (!dots && s.ai >= want) break // turn already done (too fast); skip reload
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
  // after reload (or skip): the message must still be there and answered on its own
  let result = null
  for (let i = 0; i < 200; i++) {
    const s = await state()
    const dots = s.busy
    if (!dots && s.ai >= want && (s.lastAi || '').length > 40) { result = { answered: true, playerKept: true, after: i * 2 + 's' }; break }
    if (s.err?.length) { result = { answered: false, error: s.err }; break }
    await sleep(2000)
  }
  if (!result) result = { answered: false, timedOut: true, st: await state() }
  await sleep(2500)
  const ai = devLines()
  log.push({ label: `R${n}-result`, mode, text, result, engine: ai.slice(-14) })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  console.log(`R${n} (${mode}):`, JSON.stringify(result), 'moment:', JSON.stringify(moment))
  await shot(`r4-ra-reload${n}`)
  mark(label)
}
await reloadTest(1, 'early')
await reloadTest(2, 'mid')
await reloadTest(3, 'late')
await ck('R-after', { where: whereIs(CID), clock: await clockA(CID), locs: await locsA(CID) })

// A12: rent a market stall (B17): holdings row kind stall named like "Empty Stall"
await T('A12', "I find the market keeper at Fishcross and rent the empty stall on the west side for a week, paying the rate she names.")
await ck('A12-stall', { holdings: await q(CID, 'SELECT * FROM holdings'), money: await money(), ledger: (await ledger2()).slice(-4), where: whereIs(CID) })

console.log('PHASE A DONE')
process.exit(0)
