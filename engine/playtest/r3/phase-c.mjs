// Round 3 Phase C: the road to Ostermill and back. Road encounters, tier/naming,
// checkpoints, body (hunger/stamina/weather), timeline events Day 3 noon, offscreen lives on return.
// Labels C01.. node r3/phase-c.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, aiTexts, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, whereIs, playerRow } from './h3.mjs'
import { q, money, inv, npcs, locs, clock, ledger } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-c.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 600)) }
const party = () => q(CID, 'SELECT p.entity_id, e.name, p.role, p.wage, p.status, p.task FROM party p JOIN entities e ON e.id = p.entity_id')
const encounters = () => q(CID, "SELECT id, name, kind, tier, hostile, aware, alive, location_id FROM entities WHERE kind IN ('npc','creature','band') ORDER BY id DESC LIMIT 8")
const checks = () => q(CID, 'SELECT id, turn, reason FROM checkpoints ORDER BY id DESC LIMIT 6')
const playerAll = () => q(CID, "SELECT id, name, location_id, tier, health, stamina, alive FROM entities WHERE kind='player'")
const events = () => q(CID, 'SELECT rowid, * FROM events ORDER BY rowid DESC LIMIT 6')

await connect()
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, () => CID)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) return 'dead'
  return 'ok'
}

// C01: set off upriver with the companion
await T('C01', "At first light I shoulder my bag, call my hand to me, and we take the tow road out of Tarnwick, walking hard for Ostermill.")
await ck('C01-setoff', { where: whereIs(CID), party: await party(), player: await playerAll(), clock: await clock(), locs: (await locs()).filter(l => l && (l.kind === 'wild' || l.parent_id === null || (l.name || '').includes('road') || (l.name || '').includes('Ostermill') || (l.name || '').includes('tow'))) })

// C02: the road itself; let encounters come
await T('C02', "We keep a steady pace up the tow road, watching the river for traffic and the ditches for company.")
await ck('C02-road', { where: whereIs(CID), encounters: await encounters(), checks: await checks(), clock: await clock(), player: await playerAll() })

// C03: arrive in Ostermill (whatever state the journey left us in, this asks the way on)
await T('C03', "I ask the first carter we meet on the road how far Ostermill still stands off, and we push on for it before dark.")
await ck('C03-push', { where: whereIs(CID), encounters: await encounters(), clock: await clock() })

// C04: Ostermill business: the convoy and a job of work
await T('C04', "In Ostermill I ask at the carters' yard when the wool convoy leaves for Tarnwick, and whether they need hands to load in the morning.")
await ck('C04-ostermill', { where: whereIs(CID), locs: (await locs()).slice(-8), clock: await clock() })

// C05: buy crafting materials
await T('C05', "I buy a small billet of good ash wood and a handful of long iron nails from the wainwright's yard.")
await ck('C05-materials', { money: (await money()).filter(m => m.owner_id === 1 || m.owner_kind === 'world'), inv: (await inv()).filter(i => i.owner_id === 1), ledger: (await ledger()).slice(-3) })

// C06: crafting WITH materials (a tolpin / peg from the billet, using the whetstone as an edge)
await T('C06', "I sit with the ash billet in the yard for a couple of hours and carve a set of tough mooring toggles from it, finishing them on my whetstone.")
await ck('C06-craft', { inv: (await inv()).filter(i => i.owner_id === 1), clock: await clock(), engineNote: true })

// C07: crafting WITHOUT the materials
await T('C07', "I try to hammer the iron nails into a stout boat cleat with a fence post, having no proper tools.")
await ck('C07-craftless', { inv: (await inv()).filter(i => i.owner_id === 1) })

// C08: eat and sleep at an Ostermill inn
await T('C08', "I pay for a hot supper and a bed for me and my hand at the cheapest inn in Ostermill, and we sleep until morning.")
await ck('C08-sleep', { clock: await clock(), money: (await money()).filter(m => m.owner_id === 1), player: await playerAll() })

// C09: walk home, aiming to reach Tarnwick by noon
await T('C09', "We walk back down the tow road for Tarnwick in the morning, keeping the same hard pace.")
await ck('C09-return', { where: whereIs(CID), encounters: await encounters(), checks: await checks(), clock: await clock(), party: await party() })

// C10: back in town: what happened while away (offscreen lives, convoy, Bruna)
await T('C10', "Back on the Stone Quay, I look for Bruna Hallow, and ask around after the Kittiwake and the wool convoy.")
await ck('C10-back', { where: whereIs(CID), minds: await q(CID, "SELECT m.entity_id, e.name, m.activity, m.trust, m.affection, m.fear, m.intent FROM npc_minds m JOIN entities e ON e.id = m.entity_id ORDER BY m.entity_id"), events: await events(), threads: await q(CID, 'SELECT id, kind, text, status, note FROM threads ORDER BY id'), clock: await clock() })
await shot('r3-pc-back-in-town')

console.log('PHASE C DONE')
process.exit(0)
