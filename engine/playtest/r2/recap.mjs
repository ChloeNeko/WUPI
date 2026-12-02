// Reopen a story after a long break and capture the Previously card.
// Usage: node engine/playtest/r2/recap.mjs "<card name>"
import { connect, run, sleep, shot, state } from '../h.mjs'
import fs from 'node:fs'

const cardName = process.argv[2]
await connect()
await sleep(500)

await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
await sleep(600)
await run(`document.querySelector('nav.hub button[aria-label="Saves"]')?.click()`)
await sleep(1500)
const clicked = await run(`(() => {
  const tiles = [...document.querySelectorAll('main .art-wrap')];
  const tile = tiles.find(t => (t.querySelector('span.truncate')?.textContent || '').trim() === '${cardName}');
  if (!tile) return 'no tile for ${cardName}; tiles: ' + tiles.map(t => t.querySelector('span.truncate')?.textContent).join(',');
  const card = tile.closest('[class*=art]') || tile;
  (tile.querySelector('button:not([aria-label])') || tile).click();
  return 'clicked';
})()`)
console.log(clicked)
if (!clicked.includes('clicked')) { console.log('FAILED'); process.exit(1) }
await sleep(5000)
let recap = null
for (let i = 0; i < 60; i++) {
  recap = await run(`(() => { const r = document.querySelector('.chat-recap'); return r ? r.innerText : null })()`)
  if (recap) break
  await sleep(2000)
}
console.log('RECAP:', JSON.stringify(recap))
const st = await state()
console.log('state:', JSON.stringify(st).slice(0, 200))
await shot('r2-recap')
fs.writeFileSync('C:/WUPI/engine/playtest/r2/recap.txt', recap ?? 'NO RECAP CARD')
process.exit(0)
