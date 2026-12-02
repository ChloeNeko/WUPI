// Delete every save through the app's own Saves page UI. node engine/playtest/delsaves.mjs
import { connect, run, sleep } from './h.mjs'
await connect()
await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
await sleep(700)
await run(`document.querySelector('nav.hub button[aria-label="Saves"]')?.click()`)
await sleep(900)
for (let k = 0; k < 10; k++) {
  const d = (await run(`document.querySelector('button[aria-label="Delete Save"]')`))
  if (!d) break
  await run(`document.querySelector('button[aria-label="Delete Save"]')?.click()`)
  await sleep(500)
  const had = await run(`!![...document.querySelectorAll('button')].find(b => b.getAttribute('aria-label') === 'Confirm Delete')`)
  if (had) await run(`[...document.querySelectorAll('button')].find(b => b.getAttribute('aria-label') === 'Confirm Delete')?.click()`)
  await sleep(5000)
}
console.log('remaining:', await run(`new Promise(res => { const req = indexedDB.open('keyval-store'); req.onsuccess = () => { const g = req.result.transaction('keyval','readonly').objectStore('keyval').get('wupi.chats.v1'); g.onsuccess = () => res((g.result || []).map(c => c.id.slice(0,8)).join(',')); }; })`))
process.exit(0)
