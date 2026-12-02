// Phase H4: report the assault, then finish all remaining brief items.
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, tryClick, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, whereIs } from './h3.mjs'
import { q, money, inv, clock } from './db.mjs'

const NEW = fs.readFileSync(`${OUT}/newchat.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-h4.progress.json`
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

// Y01: report Marl, get an escort
await T('Y01', "I tell the senior pilot that the surly man with the boat hook has just tried to break my arm for nothing, and I ask two of the pilots to walk me down to the watch house to swear a complaint.")
await ck('Y01-report', { where: whereIs(NEW), player: await q(NEW, "SELECT health, alive FROM entities WHERE kind='player'"), facts: await q(NEW, 'SELECT rowid, kind, summary FROM facts ORDER BY rowid DESC LIMIT 4') })

// Y02: swear the complaint + ask after the Gaffman
await T('Y02', "At the watch house I swear out my complaint against the man with the boat hook, and I ask the watch sergeant what is being done about the Gaffmen who killed a deckhand on the toll house stairs.")
await ck('Y02-watch', { where: whereIs(NEW), wanted: await q(NEW, 'SELECT * FROM wanted'), facts: await q(NEW, 'SELECT rowid, kind, summary FROM facts ORDER BY rowid DESC LIMIT 4') })

// Y03: eat
await T('Y03', "With the pilots' leave, I take the back lanes to Mother Ock's cookshop and buy a big bowl of eel stew and bread, and eat every scrap.")
await ck('Y03-eat', { purse: await purse(), where: whereIs(NEW) })

// Y04: acquire the pitch
await T('Y04', "I find the market keeper at the fish market and rent the empty pitch by the weighbeam from him for a fortnight, paying the rate he names.")
await ck('Y04-acquire', { purse: await purse(), holdings: await q(NEW, 'SELECT rowid, * FROM holdings LIMIT 5'), where: whereIs(NEW) })

// Y05: run it
await T('Y05', "I set up my letter board at the pitch and write and read letters for copper until the afternoon crowd thins.")
await ck('Y05-run', { purse: await purse(), clock: await clock(NEW) })

// Y06: weather
await T('Y06', "I ask one of the older fishermen at the market whether the weather will hold fair for the morning crossings.")

// Y07: OOC
await T('Y07', "[[Out of character for a moment: what do the coins trade at in Tarnwick?]]")

// Y08: haggle
await T('Y08', "At the chandler's I offer two thirds of the asking price for a quart of lamp oil and stand my ground on it.")
await ck('Y08-haggle', { purse: await purse(), inv: (await inv(NEW)).filter(i => i.owner_id === _pid).map(i => i.name) })

// Y09: sleep
await T('Y09', "I take a bed at the Nine Cranes and sleep until morning.")
await ck('Y09-sleep', { clock: await clock(NEW), purse: await purse(), player: await q(NEW, "SELECT health, stamina FROM entities WHERE kind='player'") })

// Y10: collect takings
await T('Y10', "In the morning I collect what the tin on my pitch holds from yesterday and set my board out again for the midday trade.")
await ck('Y10-collect', { purse: await purse(), holdings: await q(NEW, 'SELECT rowid, * FROM holdings LIMIT 5') })

// Y11: rumor check on Sefa
await T('Y11', "Over the midday lull I ask the market folk what became of the deckhand Sefa Marren's killing, and whether Vetch's Gaffmen ever answered for it.")
await ck('Y11-rumor', { hearsay: await q(NEW, 'SELECT rowid, * FROM hearsay LIMIT 5'), facts: await q(NEW, "SELECT rowid, kind, summary FROM facts WHERE summary LIKE '%Sefa%' OR summary LIKE '%Gaffman%' ORDER BY rowid DESC LIMIT 6") })

// Y12: Bruna offscreen
await T('Y12', "I stop one of the pilots at the market and ask how Bruna Hallow's fight over the bar toll stands this week.")
await ck('Y12-bruna', { minds: await q(NEW, "SELECT m.entity_id, e.name, substr(m.activity, 1, 70) AS act, m.trust, m.affection FROM npc_minds m JOIN entities e ON e.id = m.entity_id WHERE e.name LIKE '%Hallow%'"), offscreen: devLines().filter(l => l.includes('offscreen')).slice(-4) })

// Y13: train
await T('Y13', "I spend an hour copying fair-hand letters under the eye of the tally clerk at the weigh house, practicing until my wrist aches.")

// Y14: choices drawer
if (!done.has('Y14')) {
  await tryClick(`document.querySelector('.chat-tab[aria-label="Choices"]')`, 'open choices drawer Y')
  let opts = null
  for (let i = 0; i < 45; i++) { opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`); if (opts && opts.length >= 3) break; await sleep(1500) }
  await shot('r3-ph4-choices')
  await ck('Y14-choices', { opts })
  mark('Y14')
}

// Y15: quiet work day
await T('Y15', "I carry letters between the weavers' square and the quay for the rest of the afternoon.")
await ck('Y15-day', { purse: await purse(), clock: await clock(NEW) })

// Y16: supper + sleep
await T('Y16', "I take supper at the cookshop, then sleep at the Nine Cranes until morning.")
await ck('Y16-sleep', { clock: await clock(NEW) })

// Y17: the Kittiwake question (legacy wrap)
await T('Y17', "Over breakfast I ask the market keeper how the bar toll and the Kittiwake auction are remembered now the season has turned.")
await ck('Y17-legacy', { threads: await q(NEW, 'SELECT id, kind, text, status FROM threads ORDER BY id DESC LIMIT 8') })

// Y18: past the toll house stairs (Sefa's things after all these days)
await T('Y18', "On my way to the quay I pass the toll house stairs and glance over the litter there, thinking of the dead deckhand.")
await ck('Y18-toll', { where: whereIs(NEW), itemsThere: await q(NEW, "SELECT i.name FROM items i WHERE i.location_id = 5 LIMIT 14") })

// Y19: final count
await T('Y19', "I write up my ledger of the week's takings at my pitch and count my coin in the sun.")
await ck('Y19-final', { purse: await purse(), clock: await clock(NEW), where: whereIs(NEW) })

await shot('r3-ph4-end')
console.log('PHASE H4 DONE')
process.exit(0)
