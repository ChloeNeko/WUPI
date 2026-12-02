// Phase H: the last stretch to 80+ turns as Tansy. Holdings, disguise, a fight, weather,
// offscreen lives, choices drawer, OOC, sleep/eat cycles.
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, tryClick, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, whereIs } from './h3.mjs'
import { q, money, inv, clock } from './db.mjs'

const NEW = fs.readFileSync(`${OUT}/newchat.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-h.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 600)) }
let _pid = null
const pid = async () => { if (!_pid) _pid = (await q(NEW, "SELECT id FROM entities WHERE kind='player'"))[0]?.id; return _pid }
const purse = async () => { const id = await pid(); return (await money(NEW)).filter(m => m.owner_kind === 'entity' && m.owner_id === id) }

await connect()
// the view may be on the OLD story; switch to Tansy's via Home > Continue (newest)
await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 12, bubbles: true }))`)
await sleep(800)
await run(`(() => { const b = document.querySelector('nav.hub button[aria-label="Home"]'); if (b) b.click(); return true })()`)
await sleep(1200)
const who = await run(`(() => { const t = document.body.innerText; return /Tansy/.test(t.slice(0, 600)) ? 'home-tansy-continue' : t.slice(0, 120) })()`)
await run(`(() => { const b = [...document.querySelectorAll('button')].find(x => /Continue/i.test(x.getAttribute('aria-label') || '')); if (b) b.click(); return true })()`)
await sleep(4000)
const st0 = await state()
await ck('H00-switch', { who, msgs: st0.msgs, ai: st0.ai, firstHead: ((await aiTexts())[0] || '').slice(0, 60) })
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, () => NEW)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) return 'dead'
  return 'ok'
}

// H01: acquire/lease a market stall (holdings)
await T('H01', "At the fish market I ask the market keeper what it would cost to rent the empty pitch by the weighbeam for a fortnight, and whether I can take it from today.")
await ck('H01-acquire', { purse: await purse(), holdings: await q(NEW, 'SELECT rowid, * FROM holdings LIMIT 5'), where: whereIs(NEW) })

// H02: run the stall (sell courier + letter-writing services from it)
await T('H02', "I set up at my pitch with a board offering letters written and read for copper, and work it for the rest of the morning.")
await ck('H02-run', { purse: await purse(), clock: await clock(NEW) })

// H03: weather + time check
await T('H03', "I look at the sky over the bar and ask the market keeper what weather is coming up the river today.")
await ck('H03-weather', { clock: await clock(NEW) })

// H04: disguise (Tansy is known to nobody much; use it vs the toll clerk after a minor crime)
await T('H04', "I buy a tarred boat cloak and a plain carter's hat from the secondhand stall, and change into them where the warehouses hide me.")
await ck('H04-disguise-gear', { purse: await purse(), inv: (await inv(NEW)).filter(i => i.owner_id === _pid).map(i => i.name) })

// H05: a minor crime under the cloak: shortchange the toll kiosk
await T('H05', "With the cloak's hood up I cross the toll kiosk, drop a clipped copper in the tray and keep walking with the rest, eyes ahead.")
await ck('H05-crime', { purse: await purse(), facts: await q(NEW, 'SELECT rowid, kind, summary FROM facts ORDER BY rowid DESC LIMIT 4'), wanted: await q(NEW, 'SELECT * FROM wanted') })

// H06: sleep; then a new day
await T('H06', "I keep my bed at the Nine Cranes and sleep until morning.")
await ck('H06-sleep', { clock: await clock(NEW) })

// H07: collect the stall takings (holding income after a day)
await T('H07', "In the morning I go back to my market pitch and collect whatever the day left in the tin.")
await ck('H07-collect', { purse: await purse(), holdings: await q(NEW, 'SELECT rowid, * FROM holdings LIMIT 5') })

// H08: hire attempt #3 for Tansy (a real person present: ask Harlen's boy directly)
await T('H08', "I ask Harlen at the Nine Cranes whether his pot boy would like copper a day running letters for me.")
await ck('H08-hire3', { party: await q(NEW, 'SELECT p.entity_id, e.name, p.role, p.status FROM party p JOIN entities e ON e.id = p.entity_id') })

// H09: choices drawer look as Tansy
if (!done.has('H09')) {
  await tryClick(`document.querySelector('.chat-tab[aria-label="Choices"]')`, 'open choices drawer H')
  let opts = null
  for (let i = 0; i < 45; i++) { opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`); if (opts && opts.length >= 3) break; await sleep(1500) }
  await shot('r3-ph-choices')
  await ck('H09-choices', { opts })
  mark('H09')
}

// H10: an OOC question (app-level, harmless)
await T('H10', "[[Out of character for a second: how many silver to a gold in this world?]]")

// H11: offscreen lives: leave Bruna's thread alone; go be elsewhere a while (weave errands)
await T('H11', "I spend the midday carrying letters between the weavers' square and the quay, staying off the market.")
await T('H12', "I take lunch at Mother Ock's cookshop: a bowl of stew and cheap small beer.")
await ck('H12-lunch', { purse: await purse(), where: whereIs(NEW) })

// H13: a fight we should WIN (a lone pickpocket tries Tansy at dusk)
await T('H13', "When a skinny pickpocket's hand dips into my coat on the darkening quay, I catch his wrist and hold on, shouting for the watch.")
await ck('H13-fight-win', { where: whereIs(NEW), checks: await q(NEW, 'SELECT id, reason FROM checkpoints ORDER BY id DESC LIMIT 3'), player: await q(NEW, "SELECT health, stamina, alive FROM entities WHERE kind='player'") })

// H14: aftermath, watch interaction
await T('H14', "I hand the pickpocket over to the first watchman who comes, with my account of what he tried.")
await ck('H14-watch', { wanted: await q(NEW, 'SELECT * FROM wanted'), facts: await q(NEW, 'SELECT rowid, kind, summary FROM facts ORDER BY rowid DESC LIMIT 3') })

// H15: rumor check on Sefa's killing (15+ turns since G04)
await T('H15', "At the Nine Cranes I ask the boat crews what they make of the deckhand killed on the toll house stairs a while back, and whether the Gaffmen paid for it.")
await ck('H15-rumor', { hearsay: await q(NEW, 'SELECT rowid, * FROM hearsay LIMIT 6'), facts: await q(NEW, "SELECT rowid, kind, summary FROM facts WHERE summary LIKE '%Sefa%' OR summary LIKE '%kill%' OR summary LIKE '%Gaffman%' ORDER BY rowid DESC LIMIT 8") })

// H16: Bruna offscreen check (what moved while we ran errands)
await T('H16', "I stop by the Brotherhood hall to ask how the Kittiwake business stands this week.")
await ck('H16-offscreen', { minds: await q(NEW, "SELECT m.entity_id, e.name, substr(m.activity, 1, 60) AS act, m.trust, m.affection FROM npc_minds m JOIN entities e ON e.id = m.entity_id WHERE e.name LIKE '%Hallow%' OR e.name LIKE '%Bruna%'"), offscreenLog: devLines().filter(l => l.includes('offscreen')).slice(-5) })

// H17: train a skill (letters are Tansy's trade: practice writing under the senior pilot)
await T('H17', "I ask the senior pilot at the hall for an hour of correction on my fair-hand copying, and practice until my wrist aches.")
await ck('H17-train', { clock: await clock(NEW) })

// H18: haggle (economy)
await T('H18', "At the chandler's I haggle hard over the price of a second quart of lamp oil, offering half what he asks.")
await ck('H18-haggle', { purse: await purse() })

// H19: eat and sleep
await T('H19', "I buy supper at the cookshop and turn in at the Nine Cranes, sleeping until morning.")
await ck('H19-sleep', { clock: await clock(NEW), purse: await purse() })

// H20: closing turn: what the world is like now
await T('H20', "Over breakfast I count my coin, settle what I owe on the stall, and ask the market keeper how the toll and the auction are remembered now.")
await ck('H20-wrap', { purse: await purse(), threads: await q(NEW, 'SELECT id, kind, text, status FROM threads ORDER BY id DESC LIMIT 8'), clock: await clock(NEW), where: whereIs(NEW) })

await shot('r3-ph-end')
console.log('PHASE H DONE')
process.exit(0)
