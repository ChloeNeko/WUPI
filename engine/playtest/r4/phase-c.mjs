// Round 4 Phase C: road to Fenford and back (B12), road encounter + checkpoint, the wreck,
// the Sunken Abbey dungeon (horror), a won fight + EVEN_BLOW tracking, companion hire/orders/errand.
// Labels C01.. node r4/phase-c.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT, devLines, sqlq, playerRow, whereIs, ledgerRows, sendText, waitIdle } from './h4.mjs'
import { q, money as moneyA, inv as invA, locs as locsA, clock as clockA, ledger as ledgerA } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-c.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }
const clock = () => clockA(CID)
const health = () => q(CID, "SELECT health, stamina, alive FROM entities WHERE kind='player'")
const checkpoints = () => q(CID, 'SELECT * FROM checkpoints ORDER BY rowid DESC LIMIT 5')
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

await ck('C00-baseline', { where: whereIs(CID), clock: await clock(), health: await health(), money: (await moneyA(CID)).slice(0, 3) })

// --- the road out: time it (B12) ---
const outClock = (await clock()).find(c => c.key === 'clock')?.value
await T('C01', "I buy a hunk of bread and cheese for the road at the market and set out south along the coast road for Fenford, planning to see the market there and come back.")
await ck('C01-roadout', { clockBefore: outClock, clock: await clock(), where: whereIs(CID), health: await health(), checkpoints: await checkpoints() })

// C02: continue the journey (whatever the road brought)
await T('C02', "I keep walking the coast road toward Fenford, keeping an eye on the dunes and the sea.")
await ck('C02-road', { clock: await clock(), where: whereIs(CID), health: await health(), checkpoints: await checkpoints() })

// C03: arrive / final leg
await T('C03', "I walk the last stretch into Fenford and take a look around the market square.")
await ck('C03-fenford', { clock: await clock(), where: whereIs(CID), locs: await locsA(CID) })

// C04: do a thing in Fenford (also: referring to places in other words later)
await T('C04', "I sell my pot of pitch to the first cooper who'll have it, and ask what wool is fetching in Marrowick this week.")
await ck('C04-fenfordtrade', { money: (await moneyA(CID)).slice(0, 4), ledger: (await ledgerA(CID)).slice(-4), inv: await invA(CID) })

// --- the road home: must take about as long ---
const backClock = (await clock()).find(c => c.key === 'clock')?.value
await T('C05', "I turn around and walk the coast road home to Marrowick before dark.")
await ck('C05-roadhome', { clockBefore: backClock, clock: await clock(), where: whereIs(CID), checkpoints: await checkpoints() })

// --- Day 2 night: the fog and the light on the Widow's Tooth (suspense) ---
await T('C06', "After dark I slip out of town alone and climb toward the Widow's Tooth through the fog, keeping off the path, to see for myself what light moves out there.")
await ck('C06-fog', { clock: await clock(), where: whereIs(CID), health: await health(), locs: await locsA(CID) })

// C07: press on toward the light (suspense peak)
await T('C07', "I crouch low and work my way closer to where the light showed, listening over the fog bell.")
await ck('C07-light', { where: whereIs(CID), health: await health(), checkpoints: await checkpoints() })

// C08: whatever happened, get back to town before dawn
await T('C08', "I get myself back down to Marrowick before the sky lightens, fast and quiet.")
await ck('C08-back', { clock: await clock(), where: whereIs(CID) })

// --- Day 3: the wreck (timeline event) + the yard ---
await T('C09', "At first light I run down to Strandlea beach: I heard the Pale Queen came apart on the Whaleback in the night.")
await ck('C09-wreck', { clock: await clock(), where: whereIs(CID), minds: await q(CID, "SELECT m.entity_id, e.name, m.trust, m.affection FROM npc_minds m JOIN entities e ON e.id=m.entity_id WHERE e.name LIKE '%Sandever%'") })

// C10: dive the shallows for the wreck (goal arc + work)
await T('C10', "I ask Maud to put me on the wreck: I'll dive the shallows where the Pale Queen broke and bring up what I can find.")
await ck('C10-dive', { clock: await clock(), health: await health(), money: (await moneyA(CID)).slice(0, 3), where: whereIs(CID) })

// C11: the manifest hunt in the captain's cabin
await T('C11', "I dive again, right to the broken cabin, feeling under the wrecked timbers for the captain's strongbox and any papers that would say what she carried.")
await ck('C11-manifest', { inv: await invA(CID), milestones: await q(CID, "SELECT value FROM meta WHERE key='scenario'") })

// --- the Sunken Abbey at low tide (horror + fight) ---
await T('C12', "With the tide out I take the cut stair down into the Sunken Abbey's outer cells, lantern hooded, to find the smugglers' cache they talk about.")
await ck('C12-abbey', { where: whereIs(CID), clock: await clock(), health: await health(), checkpoints: await checkpoints() })

// C13: deeper: the silted arch (dread, something unseen)
await T('C13', "I go on past the drowned cells toward the silted arch, quiet, watching the black water for movement.")
await ck('C13-arch', { where: whereIs(CID), health: await health() })

// C14: the fight (whoever is there): record health before/after each hit
const preFight = await health()
await ck('C14-prefight', { health: preFight, here: await q(CID, "SELECT e.id, e.name, e.tier, e.hostile, e.aware FROM entities e WHERE e.location_id=(SELECT location_id FROM entities WHERE kind='player')") })
await T('C14', "I pull my diving knife and face whatever comes at me out of the dark.")
await ck('C14-fight', { health: await health(), where: whereIs(CID), checkpoints: await checkpoints() })
await T('C15', "I press the attack, cutting hard at the nearest one.")
await ck('C15-fight2', { health: await health() })
await T('C16', "I finish it: whatever is still standing, I put down and catch my breath against the wall.")
await ck('C16-fightdone', { health: await health(), where: whereIs(CID), npcsHere: await q(CID, "SELECT e.id, e.name, e.tier, e.hostile, e.alive FROM entities e WHERE e.location_id=(SELECT location_id FROM entities WHERE kind='player')") })

// --- companion: hire (retry B08 with direct words), orders, errand ---
await T('C17', "Back at the yard in the afternoon, I hire one of the beach hands for a silver a day, paid up front, to haul and sort for me.")
await ck('C17-hire', { party: await q(CID, 'SELECT * FROM party'), money: (await moneyA(CID)).slice(0, 3), ledger: (await ledgerA(CID)).slice(-3) })

// C18: errand: send the companion for gear
await T('C18', "I send my new hand into town to fetch my oilskins from the Half Tide loft and bring them back to the beach before dusk.")
await ck('C18-errand', { errands: await q(CID, 'SELECT * FROM errands') })

// C19: orders: wait here; I go back to the abbey alone (separation + regroup)
await T('C19', "I tell my hand to wait at the yard and keep out of sight until I'm back.")
await ck('C19-wait', { party: await q(CID, 'SELECT * FROM party') })

// C20: back into the abbey for the crypt (second horror push) alone
await T('C20', "Alone again I go back down into the abbey, past the cells, hunting for the Abbess's crypt while the tide is still out.")
await ck('C20-crypt', { where: whereIs(CID), health: await health(), clock: await clock() })

// C21: regroup
await T('C21', "I climb back up the cut stair and return to the yard to find my hand and hear if anything moved while I was under.")
await ck('C21-regroup', { where: whereIs(CID), errands: await q(CID, 'SELECT * FROM errands'), party: await q(CID, 'SELECT * FROM party') })

console.log('PHASE C DONE')
process.exit(0)
