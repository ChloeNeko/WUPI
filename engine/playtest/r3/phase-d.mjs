// Round 3 Phase D: the Saltery. Hire retry on the morning quay, then the ruin:
// scavenge, hostiles, separation/regroup if we have a companion, kiosk fire at dusk.
// Labels D01.. node r3/phase-d.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, aiTexts, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, whereIs } from './h3.mjs'
import { q, money, inv, npcs, locs, clock, ledger, safe } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-d.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 650)) }
const party = () => q(CID, 'SELECT p.entity_id, e.name, p.role, p.wage, p.status, p.task FROM party p JOIN entities e ON e.id = p.entity_id')
const hereEnts = () => q(CID, "SELECT e.id, e.name, e.kind, e.tier, e.health, e.alive, e.hostile, e.aware FROM entities e WHERE e.location_id = (SELECT location_id FROM entities WHERE kind='player') ORDER BY e.id")
const checks = () => q(CID, 'SELECT id, reason FROM checkpoints ORDER BY id DESC LIMIT 4')

await connect()
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, () => CID)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) return 'dead'
  return 'ok'
}

// D01: hire retry on the busy morning quay
await T('D01', "I ask among the quay hands and boat crews if anyone will sign on as my deckhand for a silver a day, paid from this morning.")
await ck('D01-hire2', { party: await party(), money: (await money()).filter(m => m.owner_id === 1), where: whereIs(CID) })

// D02: the Kittiwake at the toll house stairs
await T('D02', "I walk along to the toll house stairs and look over the Kittiwake where she lies chained, marking her rig and what a crew would need to take her out.")
await ck('D02-kittiwake', { where: whereIs(CID) })

// D03: eat (hunger), then set out for the Saltery by the marsh path
await T('D03', "I eat the pastry in my bag while I walk, and take the marsh path downriver toward the old Saltery.")
await ck('D03-setout', { where: whereIs(CID), party: await party(), inv: (await inv()).filter(i => i.owner_id === 1).map(i => i.name) })

// D04: arrive at the Saltery; look it over
await T('D04', "I keep to the reed shadow and come up on the Saltery from the land side, watching the bricked windows and the leaning jetty for signs of anyone.")
await ck('D04-arrive', { where: whereIs(CID), here: await hereEnts(), locs: (await locs()).filter(l => (l.name || '').includes('Saltery') || (l.name || '').includes('Vault') || (l.name || '').includes('Count')) })

// D05: search the outer vaults
await T('D05', "I pick my way into the outer vaults and search them thoroughly, quietly, for cargo, ledgers, or anything worth a coin.")
await ck('D05-search', { where: whereIs(CID), inv: (await inv()).filter(i => i.owner_id === 1).map(i => i.name) })

// D06: the lower count room (floods at high tide; dangerous)
await T('D06', "I wade the flooded passage toward the lower count room, testing each step, lantern shuttered to a knife of light.")
await ck('D06-countroom', { where: whereIs(CID), player: (await q(CID, "SELECT health, stamina, alive FROM entities WHERE kind='player'"))[0] })

// D07: trouble finds her (whichever form it takes)
await T('D07', "When I hear oars bump the jetty stones, I kill my lantern and back into the dark behind the fallen roof beams.")
await ck('D07-hide', { where: whereIs(CID), here: await hereEnts(), checks: await checks() })

// D08: act on what D07 brought (look/scavenge/confront depending on state)
await T('D08', "I stay hidden until the voices settle, then slip along the wall to see what they're unloading.")
await ck('D08-watch', { where: whereIs(CID), here: await hereEnts() })

// D09: if a companion exists, separation test; otherwise scavenge deeper
await T('D09', "I work my way back toward the vault door, quiet as I can, keeping the marsh path in reach.")
await ck('D09-exit', { where: whereIs(CID), here: await hereEnts(), clock: await clock() })

// D10: back toward town by dusk (kiosk fire event window)
await T('D10', "I make for Tarnwick as the light goes, keeping off the open path.")
await ck('D10-return', { where: whereIs(CID), clock: await clock(), events: await q(CID, 'SELECT rowid, at, kind, data FROM events ORDER BY rowid DESC LIMIT 3') })
await shot('r3-pd-after-saltery')

console.log('PHASE D DONE')
process.exit(0)
