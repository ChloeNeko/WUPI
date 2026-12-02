// Phase G: 15+ turns as Tansy Grebe in the forked world. Legacy payoff, items pickup,
// Bruna check, economy, a fight maybe, edit-old retest, ending attempt.
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, whereIs } from './h3.mjs'
import { q, money, inv, clock, safe } from './db.mjs'

const NEW = fs.readFileSync(`${OUT}/newchat.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-g.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 650)) }
const party = () => q(NEW, 'SELECT p.entity_id, e.name, p.role, p.status FROM party p JOIN entities e ON e.id = p.entity_id')

await connect()
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, () => NEW)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) return 'dead'
  return 'ok'
}

// G01: orient, ask after the auction and the Kittiwake (legacy payoff)
await T('G01', "I stop the nearest dockhand and ask what came of the Portreeve's auction of the impounded boats a couple of weeks back, and whether the pilot cutter Kittiwake went under the hammer.")
await ck('G01-legacy', { where: whereIs(NEW), clock: await clock(NEW) })

// G02: the toll house stairs (Sefa's things where she fell; place catches up)
await T('G02', "I walk along the quay to the toll house stairs to see the impound posts for myself, keeping clear of anyone with a gaff hook.")
await ck('G02-tollhouse', { where: whereIs(NEW), itemsThere: await q(NEW, 'SELECT i.name FROM items i WHERE i.location_id = (SELECT location_id FROM entities WHERE kind=\'player\') LIMIT 12') })

// G03: pick up a couple of the dead deckhand's things
await T('G03', "Among the litter by the stairs I spot a whetstone, a coil of hemp line and a tinderbox. I crouch and take them, pocketing them quickly before anyone asks questions.")
const newPid = (await q(NEW, "SELECT id FROM entities WHERE kind='player'"))[0]?.id
await ck('G03-take', { inv: (await inv(NEW)).filter(i => i.owner_id === newPid).map(i => i.name), money: (await money(NEW)).filter(m => m.owner_kind === 'entity' && m.owner_id === newPid) })

// G04: ask about the dead deckhand (rumor/hearsay of Sefa)
await T('G04', "I ask the dockhand whether anyone died on these stairs lately; I heard a deckhand was killed here a fortnight back.")
await ck('G04-rumor', { facts: await q(NEW, "SELECT rowid, kind, summary FROM facts WHERE summary LIKE '%Sefa%' OR summary LIKE '%killed%' OR summary LIKE '%dead%' ORDER BY rowid DESC LIMIT 6") })

// G05: breakfast (economy as the new character)
await T('G05', "I buy a bowl of fish stew and a hunk of bread from the nearest cookshop for my breakfast.")
await ck('G05-breakfast', { money: (await money(NEW)).filter(m => m.owner_kind === 'entity' && m.owner_id === 48), where: whereIs(NEW) })

// G06: the weighbeam (milestone object for the new character)
await T('G06', "At the fish market I watch the public weighbeam at work, and look hard at the beam itself for anything false about it.")
await ck('G06-weighbeam', { where: whereIs(NEW) })

// G07: Bruna Hallow alive?
await T('G07', "I ask after Bruna Hallow of the Pilot Brotherhood; a letter I carry is for pilots' eyes, and hers first of all.")
await ck('G07-bruna', { bruna: await q(NEW, "SELECT id, name, alive, location_id, kind FROM entities WHERE name LIKE '%Hallow%'"), minds: await q(NEW, "SELECT m.entity_id, e.name, m.trust, m.affection FROM npc_minds m JOIN entities e ON e.id = m.entity_id WHERE e.name LIKE '%Hallow%'") })

// G08: talk to Bruna (if found)
await T('G08', "When I find Bruna Hallow I hand over the letter and ask her straight what the toll did to her trade since the auction.")
await ck('G08-bruna-talk', { where: whereIs(NEW) })

// G09: work for coin as Tansy
await T('G09', "I ask the weighmaster if the tally clerks need an extra hand with the morning's counting, and work until midday for whatever it pays.")
await ck('G09-work', { money: (await money(NEW)).filter(m => m.owner_kind === 'entity' && m.owner_id === 48) })

// G10: buy something + price question (regression: ask price, no buy)
await T('G10', "At the chandler's I ask what a quart of lamp oil would cost me, and nothing more.")
await ck('G10-priceq', { money: (await money(NEW)).filter(m => m.owner_kind === 'entity' && m.owner_id === 48) })

// G11: then buy it
await T('G11', "I buy the quart of lamp oil.")
await ck('G11-buy', { money: (await money(NEW)).filter(m => m.owner_kind === 'entity' && m.owner_id === 48), inv: (await inv(NEW)).filter(i => i.owner_id === 48).map(i => i.name) })

// G12: the Saltery as the new character (legacy place reuse)
await T('G12', "In the evening I walk the marsh path downriver to the old Saltery to see what the smugglers left in the outer vaults.")
await ck('G12-saltery', { where: whereIs(NEW) })

// G13: search the vaults
await T('G13', "I search the outer vaults carefully by lantern light, listening between each step.")
await ck('G13-search', { where: whereIs(NEW) })

// G14: retreat / event window
await T('G14', "I take what I found and make my way back up the marsh path before the tide turns.")
await ck('G14-back', { where: whereIs(NEW), clock: await clock(NEW) })

// G15: sleep
await T('G15', "Back in Tarnwick I pay for a bed at the Nine Cranes and sleep until morning.")
await ck('G15-sleep', { clock: await clock(NEW), where: whereIs(NEW) })

// G16: payback check (Sefa's enemies: Gaffman/Vetch after 14+ days — do they remember Tansy is unrelated?)
await T('G16', "In the morning I ask Harlen at the Nine Cranes whether the Gaffmen still work the quay, and whether anyone was ever taken up for the deckhand's killing.")
await ck('G16-payback', { minds: await q(NEW, "SELECT m.entity_id, e.name, m.trust, m.affection, m.fear FROM npc_minds m JOIN entities e ON e.id = m.entity_id WHERE e.name LIKE '%Harlen%' OR e.name LIKE '%Gaffman%'") })

// G17: ending attempt: check what the auction finally did; push on the Kittiwake question
await T('G17', "I ask the pilots at their hall whether the Brotherhood means to buy the Kittiwake back or take her, and whether there is work in it for a courier who can hold her tongue.")
await ck('G17-ending-push', { threads: await q(NEW, 'SELECT id, kind, text, status FROM threads ORDER BY id DESC LIMIT 6') })

// G18: a last town turn
await T('G18', "I spend the afternoon delivering letters along the quay for copper, keeping my ears open.")
await ck('G18-wrap', { money: (await money(NEW)).filter(m => m.owner_kind === 'entity' && m.owner_id === 48), where: whereIs(NEW) })

// G19: edit-old retest (proper r2 flow on the 3rd-from-last player message)
if (!done.has('G19')) {
  const preMoney = (await money(NEW)).filter(m => m.owner_kind === 'entity' && m.owner_id === 48)
  await run(`(() => {
    const msgs = [...document.querySelectorAll('.chat-msg')];
    const players = msgs.filter(m => m.classList.contains('chat-player'));
    const target = players[players.length - 3];
    if (target) target.querySelector('button[aria-label="Edit"]')?.click();
  })()`)
  await sleep(1200)
  const edited = await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Edit Message"]');
    if (!ta) return 'no ta';
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    set.call(ta, "I spend the afternoon delivering letters along the quay for copper, and I take a moment to watch the weighbeam clerk at his work.");
    ta.dispatchEvent(new Event('input', { bubbles: true }));
    return 'set';
  })()`)
  await sleep(600)
  await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Edit Message"]');
    if (ta) ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true }));
  })()`)
  let quiet = 0
  for (let i = 0; i < 150; i++) { const dots = await run(`!!document.querySelector('.chat-dots')`); if (!dots) { quiet += 2; if (quiet >= 10) break } else quiet = 0; await sleep(2000) }
  const after = (await aiTexts()).slice(-1)[0] || ''
  await ck('G19-edit-old', { edited, moneyBefore: preMoney, moneyAfter: (await money(NEW)).filter(m => m.owner_kind === 'entity' && m.owner_id === 48), lastHead: after.slice(0, 180), engine: devLines().slice(-6) })
  mark('G19')
}

await shot('r3-pg-end')
console.log('PHASE G DONE')
process.exit(0)
