// Phase H2: Try Again as Tansy (2nd data point), flee Marl, then finish the sprinkle items.
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, tryClick, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, whereIs } from './h3.mjs'
import { q, money, inv, clock } from './db.mjs'

const NEW = fs.readFileSync(`${OUT}/newchat.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-h2.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 600)) }
let _pid = null
const pid = async () => { if (!_pid) _pid = (await q(NEW, "SELECT id FROM entities WHERE kind='player'"))[0]?.id; return _pid }
const purse = async () => { const id = await pid(); return (await money(NEW)).filter(m => m.owner_kind === 'entity' && m.owner_id === id) }

await connect()
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, () => NEW)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) return 'dead'
  return 'ok'
}

// Try Again (retry until the button exists)
if (!done.has('H2-tryagain')) {
  let ok = false
  for (let i = 0; i < 15 && !ok; i++) { ok = await tryClick(`[...document.querySelectorAll('.chat-fate-btn')].find(b => !b.classList.contains('is-life') && /Try Again/i.test(b.textContent || ''))`, 'Try Again (Tansy)'); if (!ok) await sleep(2000) }
  await sleep(5000)
  const s = await state()
  const pre = { hp: (await q(NEW, "SELECT health, alive, location_id FROM entities WHERE kind='player'"))[0], box: s.box, msgs: s.msgs }
  await ck('H2-tryagain', { clicked: ok, ...pre })
  mark('H2-tryagain')
}

// flee the hall, get away from Marl
await T('H2-01', "I break for the door the moment the big man moves, sprinting out of the Brotherhood hall and down the north stair, shouting for the watch as I run.")
await ck('H2-01-flee', { where: whereIs(NEW), player: await q(NEW, "SELECT health, alive FROM entities WHERE kind='player'") })

// treat the ribs
await T('H2-02', "I stop in the first quiet doorway I find, catch my breath, and bind my aching ribs as best I can with a strip of cloth.")
await ck('H2-02-treat', { effects: await q(NEW, 'SELECT name, strength, until FROM effects'), player: await q(NEW, "SELECT health, stamina FROM entities WHERE kind='player'") })

// EAT (she hasn't eaten in ages)
await T('H2-03', "At Mother Ock's cookshop I buy a big bowl of stew and bread, and eat every scrap of it.")
await ck('H2-03-eat', { purse: await purse(), clock: await clock(NEW) })

// proper acquire: rent the pitch from the market keeper
await T('H2-04', "I find the market keeper at the fish market and tell him I am renting the empty pitch by the weighbeam, starting now, whatever the fortnight's rate is.")
await ck('H2-04-acquire', { purse: await purse(), holdings: await q(NEW, 'SELECT rowid, * FROM holdings LIMIT 5'), where: whereIs(NEW) })

// run it a few hours
await T('H2-05', "I set up my board at the pitch and write letters for copper until the afternoon crowd thins.")
await ck('H2-05-run', { purse: await purse(), clock: await clock(NEW) })

// weather + clock
await T('H2-06', "I ask a fisherman whether the weather will hold fair for the morning crossings.")

// OOC question
await T('H2-07', "[[Out of character: what do the coins trade at here again?]]")

// offscreen lives: leave Bruna a day; sleep twice
await T('H2-08', "I take my earnings to the Nine Cranes, pay for a bed, and sleep until morning.")
await ck('H2-08-sleep', { clock: await clock(NEW), purse: await purse(), where: whereIs(NEW) })
await T('H2-09', "I spend the whole of the next day carrying letters between the weavers, the chandlers and the quay, taking lunch at the cookshop as I go.")
await ck('H2-09-day', { clock: await clock(NEW), purse: await purse() })

// rumor check (15+ turns after learning of the killing)
await T('H2-10', "At the Nine Cranes I ask the crews what became of the deckhand Sefa Marren's killing, and whether Vetch's Gaffmen ever answered for it.")
await ck('H2-10-rumor', { hearsay: await q(NEW, 'SELECT rowid, * FROM hearsay LIMIT 5'), facts: await q(NEW, "SELECT rowid, kind, summary FROM facts WHERE summary LIKE '%Sefa%' ORDER BY rowid DESC LIMIT 5") })

// Bruna offscreen check
await T('H2-11', "I call at the Brotherhood hall, careful of company, and ask one of the pilots how Bruna Hallow's fight over the toll stands now.")
await ck('H2-11-bruna', { minds: await q(NEW, "SELECT m.entity_id, e.name, substr(m.activity, 1, 70) AS act, m.trust FROM npc_minds m JOIN entities e ON e.id = m.entity_id WHERE e.name LIKE '%Hallow%'"), offscreen: devLines().filter(l => l.includes('offscreen')).slice(-4) })

// haggle
await T('H2-12', "At the chandler's I offer two thirds of his asking price for a quart of lamp oil, and I stand my ground on it.")
await ck('H2-12-haggle', { purse: await purse(), inv: (await inv(NEW)).filter(i => i.owner_id === _pid).map(i => i.name) })

// choices drawer final look
if (!done.has('H2-choices')) {
  await tryClick(`document.querySelector('.chat-tab[aria-label="Choices"]')`, 'open choices drawer H2')
  let opts = null
  for (let i = 0; i < 45; i++) { opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`); if (opts && opts.length >= 3) break; await sleep(1500) }
  await shot('r3-ph2-choices')
  await ck('H2-choices', { opts })
  mark('H2-choices')
}

// final sleep + wrap
await T('H2-13', "I eat supper at the cookshop, then sleep at the Nine Cranes until morning.")
await T('H2-14', "Over breakfast I ask the market keeper what the toll and the auction are remembered for, now that the season has turned.")
await ck('H2-14-wrap', { clock: await clock(NEW), purse: await purse(), threads: await q(NEW, 'SELECT id, kind, text, status FROM threads ORDER BY id DESC LIMIT 8') })

await shot('r3-ph2-end')
console.log('PHASE H2 DONE')
process.exit(0)
