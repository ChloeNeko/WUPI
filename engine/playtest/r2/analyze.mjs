// Round 2 analysis: per story timing stats, garbled-word candidates, overused-name hits,
// ledger reconstruction. node engine/playtest/r2/analyze.mjs [a|b|c]
import fs from 'node:fs'
import { spawnSync } from 'node:child_process'

const OUT = 'C:/WUPI/engine/playtest'
const which = process.argv[2] ?? 'a'
const file = { a: 'r2-a-transcript.json', b: 'r2-b-transcript.json', c: 'r2-c-transcript.json' }[which]
const chatFile = { a: 'r2/a-chatid.txt', b: 'r2/b-chatid.txt', c: 'r2/c-chatid.txt' }[which]
const t = JSON.parse(fs.readFileSync(`${OUT}/${file}`, 'utf8'))
const chatId = fs.readFileSync(`${OUT}/${chatFile}`, 'utf8').trim()

const turns = t.filter((e) => e.label && e.text && e.ms)
const med = (arr) => { const s = [...arr].sort((x, y) => x - y); return s.length ? s[Math.floor(s.length / 2)] : null }
const f9 = (x) => x == null ? '?' : (x / 1000).toFixed(1)

console.log(`\n========== TIMING (${which}, chat ${chatId.slice(0, 8)}) ==========`)
const firsts = turns.map((e) => e.tFirst).filter((x) => x != null && x >= 1500)
const dones = turns.map((e) => e.ms).filter((x) => x != null)
console.log(`turns: ${turns.length}, tFirst samples: ${firsts.length}, min/med/max first: ${f9(Math.min(...firsts))}/${f9(med(firsts))}/${f9(Math.max(...firsts))} s`)
console.log(`done min/med/max: ${f9(Math.min(...dones))}/${f9(med(dones))}/${f9(Math.max(...dones))} s`)
const slow = turns.filter((e) => e.ms > 90000)
console.log(`turns over 90s: ${slow.length}`)
for (const s of slow) console.log(`  ${s.label}: ${f9(s.ms)}s (first ${f9(s.tFirst)})`)

console.log(`\n========== PER TURN (${which}) ==========`)
for (const e of turns) console.log(`${e.label.padEnd(22)} first=${f9(e.tFirst).padStart(6)}s done=${f9(e.ms).padStart(6)}s @${(e.where?.loc ?? '').slice(0, 40)} :: ${(e.engine || []).find(l => l.includes('interpreter:'))?.replace(/\[ai\] interpreter: /, '')?.slice(0, 140) ?? ''}`)

console.log(`\n========== PROSE SCAN (${which}) ==========`)
const OVERUSED = ['elara','lyra','kael','kaelen','caelan','seraphina','thorne','elias','silas','aria','lysandra','zephyr','eldrin','aldric','vex','elowen','lirael','liora','nyx','theron','cassian','isolde','valerius','aurelia','evander','sylas']
const prose = turns.map((e) => e.reply ?? '').join('\n') + '\n' + (t.find((e) => e.label === 'opening')?.reply ?? '')
const lower = prose.toLowerCase()
const hits = OVERUSED.filter((n) => new RegExp(`\\b${n}\\b`, 'i').test(lower))
console.log('overused names in prose:', hits.length ? hits : 'none')

const words = prose.toLowerCase().match(/[a-z][a-z'’]{5,}/g) ?? []
const freq = {}
for (const w of words) freq[w] = (freq[w] ?? 0) + 1
const rare = [...new Set(words)].filter((w) => freq[w] === 1 && w.length >= 7 && !w.includes("'"))
console.log(`unique-once words (len>=7): ${rare.length}`)
console.log(rare.sort().join(' '))

const KNOWN_GARBLES = ['widately', 'suffocous', 'pierthes', 'encroaping']
const g = KNOWN_GARBLES.filter((w) => lower.includes(w))
console.log('known round-1 garbles present:', g.length ? g : 'none')

console.log(`\n========== LEDGER (${which}) ==========`)
const sqlq = (sql) => {
  const r = spawnSync('bun', ['-e', `
    const { Database } = require('bun:sqlite');
    const db = new Database(process.argv[1], { readonly: true });
    console.log(JSON.stringify(db.query(process.argv[2]).all()));
  `, `${process.env.APPDATA}/wupi/saves/${chatId}.db`, sql], { encoding: 'utf8', timeout: 30000 })
  return r.status === 0 ? JSON.parse(r.stdout) : { error: r.stderr?.slice(0, 300) }
}
const accounts = sqlq('SELECT * FROM accounts')
console.log('accounts:', JSON.stringify(accounts))
const playerAcc = accounts.find((a) => a.owner_kind === 'entity' && a.owner_id === 1)?.id
if (playerAcc != null) {
  const rows = sqlq(`SELECT l.id, l.amount, l.memo, l.turn, CASE WHEN l.to_account=${playerAcc} THEN 'IN' ELSE 'OUT' END dir FROM ledger l WHERE l.from_account=${playerAcc} OR l.to_account=${playerAcc} ORDER BY l.id`)
  let bal = 0
  for (const r of rows) { bal += r.dir === 'IN' ? r.amount : -r.amount }
  console.log(`player ledger rows: ${rows.length}, final implied balance: ${bal}`)
  for (const r of rows.slice(-12)) console.log(`  #${r.id} ${r.dir} ${r.amount} (${r.memo}) turn=${r.turn.slice(0, 8)}`)
}
console.log('\nentities:', JSON.stringify(sqlq("SELECT id, name, kind, tier, count, alive, hostile, location_id FROM entities ORDER BY id")))
console.log('\nlocations:', JSON.stringify(sqlq('SELECT id, name, kind, parent_id, built, visited FROM locations ORDER BY id')))
console.log('\nroutes:', JSON.stringify(sqlq('SELECT id, a, b, terrain, distance_km, danger FROM routes ORDER BY id')))
console.log('\ndup routes:', JSON.stringify(sqlq('SELECT r1.a, r1.b FROM routes r1 JOIN routes r2 ON ((r1.a=r2.a AND r1.b=r2.b) OR (r1.a=r2.b AND r1.b=r2.a)) AND r1.id<r2.id')))
console.log('\ncheckpoints:', JSON.stringify(sqlq('SELECT turn, reason FROM checkpoints ORDER BY id')))
