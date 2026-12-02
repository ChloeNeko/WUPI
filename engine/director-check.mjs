// Quick check that the Director still answers in its schema with the new trip shape.
//   node engine/director-check.mjs <port>
import fs from 'node:fs'
import path from 'node:path'
const port = process.argv[2]
const dir = path.join(path.dirname(new URL(import.meta.url).pathname).replace(/^\/([A-Za-z]:)/, '$1'), 'lab')
const f = fs.readdirSync(dir).find((f) => f.endsWith('-director.json'))
const { body } = JSON.parse(fs.readFileSync(path.join(dir, f), 'utf8'))
body.id_slot = 0
for (let r = 0; r < 2; r++) {
  const j = await (await fetch(`http://127.0.0.1:${port}/completion`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ ...body, seed: 77 + r }) })).json()
  const a = JSON.parse(j.content)
  for (const c of a.choices) console.log(`${c.travel ? 'TRIP ' + JSON.stringify(c.travel) : 'here'} | ${c.actions.map((x) => x.kind).join(',')} | ${c.text.slice(0, 90)}`)
}
