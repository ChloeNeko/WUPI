// Turns labeled turns (data/labeled.jsonl) into the interpreter's bank of worked examples: the
// turns the local model got wrong, with the online model's answer. The interpreter then sees the
// two most alike ones before a new turn (ai/interpret.rs, banked). Skim data/review.md first:
// the online model can be wrong too, and a wrong example teaches the wrong thing.
//   node engine/train/bank.mjs            writes data/bank-preview.jsonl only
//   node engine/train/bank.mjs --install  adds them to %APPDATA%\wupi\ai\examples\interpreter.jsonl
//   add --all to bank agreeing turns too
import fs from 'node:fs'
import path from 'node:path'

const here = path.dirname(new URL(import.meta.url).pathname).replace(/^\/([A-Za-z]:)/, '$1')
const data = path.join(here, 'data')
const install = process.argv.includes('--install')
const all = process.argv.includes('--all')
const read = (f) => (fs.existsSync(f) ? fs.readFileSync(f, 'utf8').split('\n').filter(Boolean).map((l) => JSON.parse(l)) : [])

const labeled = read(path.join(data, 'labeled.jsonl')).filter((r) => all || !r.agree)
const lines = labeled.map((r) => ({ user: r.user, answer: JSON.stringify(r.label) }))
fs.writeFileSync(path.join(data, 'bank-preview.jsonl'), lines.map((l) => JSON.stringify(l)).join('\n') + (lines.length ? '\n' : ''))
console.log(`${lines.length} examples -> engine/train/data/bank-preview.jsonl`)

if (install) {
  const dir = path.join(process.env.APPDATA || '', 'wupi', 'ai', 'examples')
  const file = path.join(dir, 'interpreter.jsonl')
  fs.mkdirSync(dir, { recursive: true })
  const have = new Set(read(file).map((l) => l.user))
  const fresh = lines.filter((l) => !have.has(l.user))
  if (fresh.length) fs.appendFileSync(file, fresh.map((l) => JSON.stringify(l)).join('\n') + '\n')
  console.log(`${fresh.length} new examples added to ${file} (WUPI reads it again on the next turn)`)
}
