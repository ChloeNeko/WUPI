// Phase H3: slip away from Marl, then finish the remaining brief items to reach 80+ turns.
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, tryClick, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, whereIs } from './h3.mjs'
import { q, money, inv, clock } from './db.mjs'

const NEW = fs.readFileSync(`${OUT}/newchat.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-h3.progress.json`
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

// X01: slip away from the hostile man
await T('X01', "Keeping my eyes off the surly man with the boat hook, I gather my letters, thank the pilots quietly, and slip out of the hall and down the north stair to the quay.")
await ck('X01-slip', { where: whereIs(NEW), player: await q(NEW, "SELECT health, alive FROM entities WHERE kind='player'") })

// X02: eat properly
await T('X02', "At Mother Ock's cookshop I buy a big bowl of the eel stew and a hunk of bread, and eat every scrap.")
await ck('X02-eat', { purse: await purse(), clock: await clock(NEW) })

// X03: acquire the pitch properly (direct order)
await T('X03', "I find the market keeper at the fish market and rent the empty pitch by the weighbeam from him for the next fortnight, paying the rate he names.")
await ck('X03-acquire', { purse: await purse(), holdings: await q(NEW, 'SELECT rowid, * FROM holdings LIMIT 5'), where: whereIs(NEW) })

// X04: run the pitch for the afternoon
await T('X04', "I set up my letter board at the pitch and write and read letters for copper until the afternoon crowd thins.")
await ck('X04-run', { purse: await purse(), clock: await clock(NEW) })

// X05: weather
await T('X05', "I ask one of the older fishermen whether the weather will hold fair for the morning crossings of the bar.")

// X06: OOC coin rate
await T('X06', "[[Out of character for a moment: what do the coins trade at in Tarnwick?]]")

// X07: haggle at the chandler
await T('X07', "At the chandler's I offer two thirds of the asking price for a quart of lamp oil and stand my ground.")
await ck('X07-haggle', { purse: await purse(), inv: (await inv(NEW)).filter(i => i.owner_id === _pid).map(i => i.name) })

// X08: sleep
await T('X08', "I take a bed at the Nine Cranes and sleep until morning.")
await ck('X08-sleep', { clock: await clock(NEW), purse: await purse() })

// X09: collect takings next day (holding income)
await T('X09', "In the morning I collect what the tin on my pitch holds from yesterday, and set out my board again for the midday trade.")
await ck('X09-collect', { purse: await purse(), holdings: await q(NEW, 'SELECT rowid, * FROM holdings LIMIT 5') })

// X10: rumor check (Sefa's killing, many turns later)
await T('X10', "At the Nine Cranes I ask the boat crews what became of the deckhand Sefa Marren's killing on the toll house stairs, and whether Vetch's Gaffmen ever answered for it.")
await ck('X10-rumor', { hearsay: await q(NEW, 'SELECT rowid, * FROM hearsay LIMIT 5'), facts: await q(NEW, "SELECT rowid, kind, summary FROM facts WHERE summary LIKE '%Sefa%' OR summary LIKE '%Gaffman%' ORDER BY rowid DESC LIMIT 6") })

// X11: Bruna offscreen
await T('X11', "I stop one of the pilots on the quay, well away from their hall, and ask how Bruna Hallow's fight over the bar toll stands this week.")
await ck('X11-bruna', { minds: await q(NEW, "SELECT m.entity_id, e.name, substr(m.activity, 1, 70) AS act, m.trust, m.affection FROM npc_minds m JOIN entities e ON e.id = m.entity_id WHERE e.name LIKE '%Hallow%'"), offscreen: devLines().filter(l => l.includes('offscreen')).slice(-4) })

// X12: training
await T('X12', "I spend an hour in the afternoon copying fair-hand letters under the eye of the tally clerk at the weigh house, practicing until my wrist aches.")
await ck('X12-train', { clock: await clock(NEW) })

// X13: choices drawer final
if (!done.has('X13')) {
  await tryClick(`document.querySelector('.chat-tab[aria-label="Choices"]')`, 'open choices drawer X')
  let opts = null
  for (let i = 0; i < 45; i++) { opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`); if (opts && opts.length >= 3) break; await sleep(1500) }
  await shot('r3-ph3-choices')
  await ck('X13-choices', { opts })
  mark('X13')
}

// X14: a quiet errand day
await T('X14', "I carry letters between the weavers' square and the quay all afternoon, taking my supper at the cookshop when the light goes.")
await ck('X14-day', { purse: await purse(), clock: await clock(NEW) })

// X15: sleep; the final wrap on the next morning
await T('X15', "I sleep at the Nine Cranes until morning.")
await T('X16', "Over breakfast I ask the market keeper how the bar toll and the Kittiwake auction are remembered now the season has turned.")
await ck('X16-wrap', { clock: await clock(NEW), purse: await purse(), threads: await q(NEW, 'SELECT id, kind, text, status FROM threads ORDER BY id DESC LIMIT 8'), where: whereIs(NEW) })

// X17: a last walk past the toll house (Sefa's things, picked over after all these days?)
await T('X17', "On my way to the quay I pass the toll house stairs and glance over the litter there, thinking of the dead deckhand.")
await ck('X17-toll', { where: whereIs(NEW), itemsThere: await q(NEW, "SELECT i.name FROM items i WHERE i.location_id = 5 LIMIT 14") })

// X18: a final quiet turn
await T('X18', "I write up my ledger of the week's takings at my pitch and count my coin in the sun.")
await ck('X18-final', { purse: await purse(), clock: await clock(NEW) })

await shot('r3-ph3-end')
console.log('PHASE H3 DONE')
process.exit(0)
