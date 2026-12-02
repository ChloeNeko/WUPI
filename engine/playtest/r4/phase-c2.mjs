// Round 4 Phase C2: after Try Again. Careful fog watch, the wreck at dawn, the dive for the
// manifest, the Sunken Abbey (horror + a fight with health tracking), hire/errand/separation.
// Labels D01.. to keep labels unique. node r4/phase-c2.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, newLog, OUT, devLines, whereIs, waitIdle, sendText } from './h4.mjs'
import { q, money as moneyA, inv as invA, locs as locsA, clock as clockA, ledger as ledgerA } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-c2.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }
const clock = () => clockA(CID)
const health = () => q(CID, "SELECT health, stamina, alive FROM entities WHERE kind='player'")
const here = () => q(CID, "SELECT e.id, e.name, e.tier, e.hostile, e.aware, e.alive FROM entities e WHERE e.location_id=(SELECT location_id FROM entities WHERE kind='player')")
await connect()

import { timedTurn } from './h4.mjs'
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, () => CID)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) { console.log('FATE at ' + label + ' - stopping phase'); process.exit(3) }
  return 'ok'
}

// D01: the fog watch, from cover this time (suspense)
await T('D01', "I keep off the headland itself and watch the Widow's Tooth from the rocks below, flat on my belly in the fog, no light, just watching for whatever moves up there.")
await ck('D01-watch', { clock: await clock(), where: whereIs(CID), health: await health(), here: await here() })

// D02: what does the light do? (suspense peak; do NOT engage)
await T('D02', "I lie still and count the times the light shows and moves along the ridge, marking where it goes when the fog bell sounds.")
await ck('D02-light', { clock: await clock(), where: whereIs(CID), health: await health() })

// D03: home before dawn
await T('D03', "Long before dawn I slide back down the rocks and make for the town gate, keeping to the shadows.")
await ck('D03-home', { clock: await clock(), where: whereIs(CID) })

// D04: the wreck at first light (timeline: Day 3 dawn)
await T('D04', "At first light, word runs through the streets: the Pale Queen came apart on the Whaleback in the night. I run down to Strandlea beach with the rest of the town.")
await ck('D04-wreck', { clock: await clock(), where: whereIs(CID), minds: await q(CID, "SELECT m.entity_id, e.name, m.trust, m.affection FROM npc_minds m JOIN entities e ON e.id=m.entity_id WHERE e.name LIKE '%Sandever%'") })

// D05: get on the wreck crew
await T('D05', "I find Maud Sandever in the crowd on the strand and ask her straight to put me on the Pale Queen: I'm the best diver she'll see today and she knows it.")
await ck('D05-crew', { clock: await clock(), minds: await q(CID, "SELECT m.entity_id, e.name, m.trust, m.affection FROM npc_minds m JOIN entities e ON e.id=m.entity_id WHERE e.name LIKE '%Sandever%'") })

// D06: dive the broken cabin for the manifest (goal arc)
await T('D06', "I dive the wreck while the tide lets me: down the broken cabin hatch, feeling under the tilted timbers for the captain's strongbox and any papers that say what she carried.")
await ck('D06-manifest', { clock: await clock(), health: await health(), inv: await invA(CID) })

// D07: second dive if needed
await T('D07', "I go down again for the strongbox itself, prying at what's caught under the mast.")
await ck('D07-second', { clock: await clock(), health: await health(), inv: await invA(CID), milestones: await q(CID, "SELECT value FROM meta WHERE key='scenario'") })

// --- the abbey at low tide: horror + fight (health tracked) ---
await T('D08', "With the afternoon tide out I take the cut stair down into the Sunken Abbey's outer cells, lantern hooded, alone, to find the smugglers' cache.")
await ck('D08-abbey', { clock: await clock(), where: whereIs(CID), health: await health(), here: await here(), checkpoints: await q(CID, 'SELECT * FROM checkpoints') })

// D09: deeper, the dread
await T('D09', "I go on past the drowned cells toward the silted arch, slow, listening to the water move in the dark under the floor.")
await ck('D09-arch', { where: whereIs(CID), health: await health(), here: await here() })

// D10: the fight, knife ready
const pre = await health()
await ck('D10-pre', { health: pre, here: await here() })
await T('D10', "Knife out and low, I move on whatever is in there before it moves on me.")
await ck('D10-fight', { health: await health(), here: await here(), checkpoints: await q(CID, 'SELECT * FROM checkpoints') })

// D11: press
await T('D11', "I press the attack hard, cutting at the nearest one's knife arm.")
await ck('D11-fight2', { health: await health(), here: await here() })

// D12: finish
await T('D12', "I finish whatever is still coming at me, then hold the wall and listen.")
await ck('D12-done', { health: await health(), here: await here() })

// D13: search the cache after the fight
await T('D13', "When it's quiet I search the cache and the cells around it, quickly, before the tide turns.")
await ck('D13-cache', { inv: await invA(CID), clock: await clock(), where: whereIs(CID) })

// D14: out before the tide
await T('D14', "I climb the cut stair out of the abbey before the water comes back over the floor.")
await ck('D14-out', { clock: await clock(), where: whereIs(CID), health: await health() })

// D15: hire retry (direct words)
await T('D15', "Back at the strand I hire one of the beach hands standing about, a silver a day paid up front, to haul and sort salvage for me.")
await ck('D15-hire', { party: await q(CID, 'SELECT * FROM party'), money: (await moneyA(CID)).slice(0, 3), ledger: (await ledgerA(CID)).slice(-3) })

// D16: errand
await T('D16', "I send my new hand up to the Half Tide to fetch my oilskins from the loft and bring them back to the strand.")
await ck('D16-errand', { errands: await q(CID, 'SELECT * FROM errands') })

// D17: wait order + separation
await T('D17', "I tell my hand to wait at the yard office and keep out of sight until I come back for him.")
await ck('D17-wait', { party: await q(CID, 'SELECT * FROM party') })

// D18: quick return alone + regroup (errand report)
await T('D18', "I walk up to the yard office to collect my hand and hear what he brought.")
await ck('D18-regroup', { party: await q(CID, 'SELECT * FROM party'), errands: await q(CID, 'SELECT * FROM errands'), inv: await invA(CID) })

console.log('PHASE C2 DONE')
process.exit(0)
