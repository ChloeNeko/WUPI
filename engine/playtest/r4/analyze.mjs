// Round 4 analysis: timing stats, slow turns, name/place audits from the transcript + DBs.
// node r4/analyze.mjs
import fs from 'node:fs'
const OUT = 'C:/WUPI/engine/playtest/r4'
const t = JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8'))
const turns = t.filter(x => x.label && x.text && typeof x.tDone === 'number')
const firsts = turns.map(x => x.tFirst).filter(v => typeof v === 'number' && v >= 0)
const dones = turns.map(x => x.tDone)
const med = (a) => { const s = [...a].sort((x, y) => x - y); const m = Math.floor(s.length / 2); return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2 }
const r1 = (v) => Math.round(v * 10) / 10
console.log(`turns with timing: ${turns.length}`)
console.log(`tFirst: min ${r1(Math.min(...firsts))}s median ${r1(med(firsts))}s max ${r1(Math.max(...firsts))}s`)
console.log(`tDone:  min ${r1(Math.min(...dones))}s median ${r1(med(dones))}s max ${r1(Math.max(...dones))}s`)
console.log(`turns over 90s: ${dones.filter(d => d > 90).length}`)
for (const x of turns.filter(x => x.tDone > 90)) console.log(`  SLOW ${x.label}: ${r1(x.tDone)}s :: ${(x.text || '').slice(0, 80)}`)
console.log(`turns over 60s: ${dones.filter(d => d > 60).length}`)
console.log(`tFirst 0s turns (instant first word):`, firsts.filter(f => f < 0.05).length, 'of', firsts.length)
const errs = t.filter(x => x.error || x.timedOut)
console.log(`errors/timeouts recorded: ${errs.length}`, JSON.stringify(errs.map(e => e.label)))

// query both saves via wq
import { spawnSync } from 'node:child_process'
const wq = (cid, sql) => {
  const db = `${process.env.APPDATA}/wupi/saves/${cid}.db`
  const r = spawnSync('bun', ['-e', `const {Database}=require('bun:sqlite');const db=new Database(process.argv[1],{readonly:true});try{console.log(JSON.stringify(db.query(process.argv[2]).all()))}catch(e){console.log('[]')}`, db, sql], { encoding: 'utf8', timeout: 30000 })
  try { return JSON.parse(r.stdout) } catch { return [] }
}
for (const [cid, name] of [['378e6cb4-e3dd-449d-9e03-fabc49920299', 'SENNA'], ['90037a69-1c08-4847-b572-6f6dd39498dd', 'RUTH']]) {
  console.log(`\n===== ${name} (${cid}) =====`)
  const ents = wq(cid, "SELECT id, name, kind FROM entities WHERE kind != 'player'")
  const people = ents.filter(e => e.kind === 'npc' || e.kind === 'fallen')
  const firsts = people.map(p => (p.name || '').split(' ')[0])
  const dup = firsts.filter((f, i) => firsts.indexOf(f) !== i && f)
  console.log(`people: ${people.length}; duplicate first names: ${JSON.stringify([...new Set(dup)])}`)
  console.log(`article/truncated names: ${JSON.stringify(people.map(p => p.name).filter(n => /^(A|An|The) /.test(n) || /^(Junior|Senior|Clerk)/.test(n) || (n && n.split(' ').length === 1 && n.length > 25)).slice(0, 10))}`)
  const locs = wq(cid, 'SELECT id, name, kind, parent_id FROM locations')
  const lnames = locs.map(l => l.name)
  const dupLoc = lnames.filter((n, i) => lnames.indexOf(n) !== i)
  console.log(`places: ${locs.length}; exact dupes: ${JSON.stringify([...new Set(dupLoc)])}`)
  // near-dupe: same significant word
  const sig = (n) => (n || '').toLowerCase().replace(/^(the|a|an|old)\s+/, '').replace(/\b(street|road|inn|house|baths?|market|quay|beach|cliffs?|ridge|strait|river|settlement|room|office|hall|yard)\b/g, '').trim()
  const seen = new Map()
  const nearDup = []
  for (const l of locs) { const k = sig(l.name); if (k && seen.has(k) && seen.get(k) !== l.name) nearDup.push(seen.get(k) + ' ~ ' + l.name); seen.set(k, l.name) }
  console.log(`near-dupe places (same distinct words): ${JSON.stringify(nearDup.slice(0, 8))}`)
  const lockedCount = 0
  const ck = wq(cid, 'SELECT COUNT(*) n FROM checkpoints').n
  console.log(`checkpoints: ${ck}`)
}
