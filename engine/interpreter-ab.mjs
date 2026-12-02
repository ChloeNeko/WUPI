// One-off A/B: runs the lab's interpreter requests in the old shape (old instructions, no worked
// examples, no "goes", no "places", trips by name only) to compare with the new one.
//   node engine/interpreter-ab.mjs <port> <filter...>
import fs from 'node:fs'
import path from 'node:path'
const port = process.argv[2]
const names = process.argv.slice(3)
const here = path.dirname(new URL(import.meta.url).pathname).replace(/^\/([A-Za-z]:)/, '$1')
const dir = path.join(here, 'lab')
const old = JSON.parse(fs.readFileSync(path.join(here, 'old-interpreter.json'), 'utf8')).system
for (const f of fs.readdirSync(dir).filter((f) => f.endsWith('.json')).sort()) {
  const { name, body } = JSON.parse(fs.readFileSync(path.join(dir, f), 'utf8'))
  if (!name.startsWith('interpreter') || !names.some((n) => name.includes(n))) continue
  const p = body.prompt
  const lastUser = p.lastIndexOf('<|turn>user\n')
  let user = p.slice(lastUser)
  user = user.replace(/,?"places":\[(\[[^\]]*\],?)*\]/, '')
  if (user.includes('"places"')) throw new Error('places left in ' + name)
  body.prompt = `<bos><|turn>system\n${old}<turn|>\n` + user
  const sc = body.json_schema
  delete sc.properties.goes
  sc.required = sc.required.filter((k) => k !== 'goes')
  sc.properties.travel = { anyOf: [{ type: 'null' }, { type: 'object', properties: { to_name: { type: 'string', minLength: 1, maxLength: 60 }, method: { enum: ['walk', 'ride', 'cart', 'ship', 'fly', 'teleport'] } }, required: ['to_name', 'method'] }] }
  body.id_slot = 1
  for (let r = 0; r < 2; r++) {
    const res = await fetch(`http://127.0.0.1:${port}/completion`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ ...body, seed: 1000 + r }) })
    const j = await res.json()
    console.log(`OLD ${name} #${r + 1}: ${j.content}`)
  }
}
