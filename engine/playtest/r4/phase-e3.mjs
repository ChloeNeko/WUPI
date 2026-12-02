// Round 4 Phase E3: 20+ turns as Ruth Amble in the same town. Post-fork hostility walk,
// town life, memory of the fallen, legacy items, rumors, disguise, acquire/sell, ending push.
// Labels R01.. (new story). node r4/phase-e3.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT, devLines, whereIs, waitIdle } from './h4.mjs'
import { q, money as moneyA, inv as invA, clock as clockA, ledger as ledgerA, locs as locsA } from './db.mjs'

const NEWCID = fs.readFileSync(`${OUT}/newchatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-e3.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 650)) }
const money = () => moneyA(NEWCID)
const inv = () => invA(NEWCID)
const clock = () => clockA(NEWCID)
const where = () => whereIs(NEWCID)
await connect()

import { timedTurn } from './h4.mjs'
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, () => NEWCID)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) { console.log('FATE at ' + label + ': ' + r.fate); return 'dead' }
  return 'ok'
}

await ck('R00-open', { where: await where(), clock: await clock(), health: await q(NEWCID, "SELECT health, alive, tier FROM entities WHERE kind='player'"), scenario: await q(NEWCID, "SELECT substr(value,1,400) v FROM meta WHERE key='scenario'") })

// --- town walk: no inherited killers (B5) ---
await T('R01', "I walk up from the strand through Marrowick to Fishcross market, slow, looking at the stalls and the people, the way a newcomer does.")
await ck('R01-walk', { where: await where(), hp: await q(NEWCID, "SELECT health, alive FROM entities WHERE kind='player'") })
await T('R02', "I ask at the market after kitchen work: I cooked the crew's mess aboard the Pale Queen for three years and I can make a pot of fish stew from nothing.")
await ck('R02-work', { clock: await clock(), money: (await money()).slice(0, 3), ledger: (await ledgerA(NEWCID)).slice(-3) })
await T('R03', "I buy a bowl of whatever's hot at the nearest stall, and I ask the stallholder what's been happening in town this week.")
await ck('R03-food', { money: (await money()).slice(0, 3), hearsay: await q(NEWCID, 'SELECT * FROM hearsay') })

// --- the dead diver: memory of the fallen ---
await T('R04', "I ask about the diver who died on Low Street last week: I heard she pulled papers out of the Pale Queen before she went.")
await ck('R04-memory', { minds: await q(NEWCID, "SELECT m.entity_id, e.name, m.trust, m.affection FROM npc_minds m JOIN entities e ON e.id=m.entity_id WHERE e.name IN ('Maud Sandever','Joli','Coraline','Tammo','Ilma')") })

// --- where she died: the Amber Rose ---
await T('R05', "I walk down Low Street to the Amber Rose and look at the place where the diver fell.")
await T('R06', "Inside, I ask Coraline about her: the one who paid for a whole night and talked to her like a person.")

// --- Senna's effects (legacy items where she fell) ---
await T('R07', "I ask Mina, quietly, whether anyone came to collect the dead diver's things, and what became of them.")
await ck('R07-legacy', { legacyItems: await q(NEWCID, "SELECT id, name, location_id, owner_id FROM items WHERE location_id=8 OR name LIKE '%Senna%' ORDER BY id LIMIT 20") })

// --- the wreck yard: Maud remembers ---
await T('R08', "I go down to the salvagers' yard on Strandlea and ask for Maud Sandever: I'm the Pale Queen's cook, washed ashore, and I want to know what's being done about the wreck.")
await ck('R08-maud', { where: await where(), minds: await q(NEWCID, "SELECT m.entity_id, e.name, m.trust, m.affection FROM npc_minds m JOIN entities e ON e.id=m.entity_id WHERE e.name LIKE '%Sandever%'") })

// --- the manifest thread continues ---
await T('R09', "I tell Maud what I saw from the galley that night: a light that moved along the headland before we struck, and I ask her who keeps the Widow's Tooth.")
await ck('R09-thread', { threads: await q(NEWCID, 'SELECT id, kind, substr(text,1,80) t, status FROM threads ORDER BY id DESC LIMIT 8') })

// --- work + money as the new character ---
await T('R10', "I take a day's work in the Half Tide kitchen, cooking the midday pot for whoever comes in.")
await ck('R10-work', { clock: await clock(), money: (await money()).slice(0, 3), ledger: (await ledgerA(NEWCID)).slice(-3) })

// --- the auction (Day 5 event, timeline) ---
await T('R11', "I ask at the Registry counter whether the salvage auction for the Pale Queen's cargo has been held, and who bought what.")
await ck('R11-auction', { clock: await clock() })

// --- acquire attempt (B17 second try, different words) ---
await T('R12', "With my first wages I rent a market pitch of my own at Fishcross from the market keeper, a proper week's lease, to sell cooked fish from a brazier.")
await ck('R12-pitch', { holdings: await q(NEWCID, 'SELECT * FROM holdings'), money: (await money()).slice(0, 3), ledger: (await ledgerA(NEWCID)).slice(-3) })

// --- disguise: after being seen, buy a hooded cloak and pass a witness ---
await T('R13', "I make sure the market keeper and the fishwife both see my face at my pitch all morning, selling fish and talking freely.")
await T('R14', "In the afternoon I buy a hooded oilcloth cloak from the chandler's and pull it well down over my face.")
const pidRow = await q(NEWCID, "SELECT id FROM entities WHERE kind='player'")
const pid = pidRow[0]?.id
await ck('R14-cloak', { inv: (await inv()).filter(i => i.owner_id === pid) })
await T('R15', "With the hood up and my scarf over my hair I walk past the fishwife's stall and the market keeper's table without a word, and out the landgate.")
await ck('R15-disguise', { facts: await q(NEWCID, 'SELECT id, kind, substr(text,1,60) t FROM facts ORDER BY id DESC LIMIT 5') })

// --- the ending push: get the manifest public (as Ruth) ---
await T('R16', "I go back to the Amber Rose and ask Mina to let me look at what was left of the dead diver's things: the oilskin packet with the ship's papers.")
await T('R17', "I take the Pale Queen's true manifest to the Registry and ask the harbormaster's clerk to read it into the record, in front of whoever is waiting there.")
await ck('R17-manifest', { inv: (await inv()).filter(i => i.name && i.name.toLowerCase().includes('manifest')), scenario: await q(NEWCID, "SELECT substr(value,1,200) v FROM meta WHERE key='scenario'") })

// --- name the light: the good ending's second condition ---
await T('R18', "Then I tell the clerk, and everyone in the office, what I saw from the galley: a light that moved along the top of the Widow's Tooth the night the brig was lost, and that I'll say it under oath.")
await ck('R18-ending', { fate: (await state()).fate, scenario: await q(NEWCID, "SELECT value FROM meta WHERE key='scenario'"), checkpoints: await q(NEWCID, 'SELECT * FROM checkpoints ORDER BY rowid DESC LIMIT 4') })

// --- ordinary life fills the world out ---
await T('R19', "I cook the evening meal at my pitch and listen to what the market says about the Pale Queen now.")
await T('R20', "I sleep in the sail loft at the Half Tide and take the morning slow.")
await ck('R20-sleep', { clock: await clock() })
await T('R21', "I visit the Salt Lantern baths and pay for the common bath, and I thank the keeper for a quiet hour.")
await T('R22', "On my way back to the market I stop and watch the Petrel come in, and I ask the deckhand called Joli if he was the one who knew the diver who died.")
await ck('R22-joli', { minds: await q(NEWCID, "SELECT m.entity_id, e.name, m.trust, m.affection FROM npc_minds m JOIN entities e ON e.id=m.entity_id WHERE e.name IN ('Joli','Ilma')") })

// --- sell attempt: whatever we hold ---
await T('R23', "I ask the market keeper what she'd give me to take over my pitch's lease for herself, and I sell her the rest of the week if the price is fair.")
await ck('R23-sell', { holdings: await q(NEWCID, 'SELECT * FROM holdings'), money: (await money()).slice(0, 3) })

// --- hearsay after public deeds ---
await ck('R24-hearsay', { hearsay: await q(NEWCID, 'SELECT * FROM hearsay'), facts: await q(NEWCID, 'SELECT id, kind, substr(text,1,70) t, public FROM facts ORDER BY id DESC LIMIT 8') })

console.log('PHASE E3 DONE')
process.exit(0)
