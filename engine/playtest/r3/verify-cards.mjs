// Verify the prior session's cards exist and are complete. node r3/verify-cards.mjs
import { connect, run, idb, sleep } from './h3.mjs'

await connect()
await sleep(500)
const players = await idb(`return ((await get('wupi.players.v1'))||[]).map(p => ({ name: p.name, descLen: (p.description||'').length }))`)
const codex = await idb(`return ((await get('wupi.codex.v1'))||[]).map(c => ({ name: c.name, n: c.entries.length, kws: c.entries.map(e => e.keywords) }))`)
const cards = await idb(`return ((await get('wupi.cards.v1'))||[]).map(c => ({ id: c.id, name: c.name, kind: c.kind, codex: (c.codex||[]).length, intros: (c.introductions||[]).length, descLen: (c.description||'').length }))`)
console.log(JSON.stringify({ players, codex, cards }, null, 1))
const world = cards.find(c => c.name === 'Tarnwick')
if (world) {
  const full = await idb(`const cs = await get('wupi.cards.v1'); const c = cs.find(x => x.id === '${world.id}'); return { codexIds: c.codex, intro0: c.introductions[0].slice(0, 300) }`)
  console.log('WORLD DETAIL', JSON.stringify(full, null, 1))
}
process.exit(0)
