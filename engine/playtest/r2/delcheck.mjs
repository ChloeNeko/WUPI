// Throwaway story delete check: play 2 turns on the Brimford (round 1) world card,
// delete it through Saves, then watch %APPDATA%/wupi/saves for the .db/-wal/-shm files.
// node engine/playtest/r2/delcheck.mjs
import fs from 'node:fs'
import { connect, run, idb, sleep, state, aiTexts } from '../h.mjs'

const SAVES = `${process.env.APPDATA}/wupi/saves`
await connect()
await sleep(500)

async function startStory() {
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await run(`document.querySelector('nav.hub button[aria-label="Cards"]')?.click()`)
  await sleep(900)
  await run(`(() => {
    const btn = [...document.querySelectorAll('button[aria-label="Play"]')].find(b => {
      const wrap = b.closest('.art-wrap');
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'Brimford';
    });
    if (!btn) throw new Error('no Brimford play button');
    btn.click();
  })()`)
  await sleep(900)
  await run(`(() => {
    const btn = [...document.querySelectorAll('button[aria-label="Play"]')].find(b => {
      const wrap = b.closest('.art-wrap');
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'Brimford';
    });
    const wrap = btn.closest('.art-wrap');
    [...wrap.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Odile Ferrow'))?.click();
  })()`)
  await sleep(3000)
  const cards = await idb(`return (await get('wupi.cards.v1'))`)
  const card = cards.find(c => c.name === 'Brimford')
  return await idb(`const chats = await get('wupi.chats.v1'); const cs = chats.filter(c => c.cardId === '${card.id}'); cs.sort((a,b)=>a.updatedAt-b.updatedAt); return cs[cs.length-1].id`)
}

const chatId = await startStory()
console.log('throwaway chat:', chatId)
for (let i = 0; i < 150; i++) { const s = await state(); if (!s.busy && s.ai >= 1) break; await sleep(2000) }
await sleep(2000)

const send = async (text) => {
  await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Message"]');
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    set.call(ta, ${JSON.stringify(text)});
    ta.dispatchEvent(new Event('input', { bubbles: true }));
  })()`)
  await sleep(150)
  await run(`document.querySelector('.chat-send').click()`)
}
await send('I look around the yard and ask the first carter where the Sooth Candle stands.')
let s = await state()
for (let i = 0; i < 150 && s.busy; i++) { await sleep(2000); s = await state() }
await sleep(2000)
await send('I walk to the Sooth Candle and go inside.')
s = await state()
for (let i = 0; i < 150 && s.busy; i++) { await sleep(2000); s = await state() }
await sleep(3000)
console.log('two turns done, msgs:', (await state()).msgs)

// delete through the Saves page
await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
await sleep(600)
await run(`document.querySelector('nav.hub button[aria-label="Saves"]')?.click()`)
await sleep(1200)
const found = await run(`(() => {
  const items = [...document.querySelectorAll('.saves-item, [class*=save]')];
  return items.length;
})()`)
console.log('saves page items:', found)
// find the delete button for the newest save (the throwaway is newest)
await run(`document.querySelector('button[aria-label="Delete Save"]')?.click()`)
await sleep(700)
const had = await run(`!![...document.querySelectorAll('button')].find(b => b.getAttribute('aria-label') === 'Confirm Delete')`)
if (had) await run(`[...document.querySelectorAll('button')].find(b => b.getAttribute('aria-label') === 'Confirm Delete')?.click()`)
console.log('delete clicked, confirm shown:', had, 'at', new Date().toISOString())

const t0 = Date.now()
let gone = false
while (Date.now() - t0 < 620000) {
  const files = fs.readdirSync(SAVES).filter(f => f.startsWith(chatId))
  if (files.length === 0) { gone = true; break }
  await sleep(10000)
}
console.log(`files ${gone ? 'GONE' : 'STILL PRESENT'} after ${Math.round((Date.now() - t0) / 1000)}s`)
console.log('dir now:', fs.readdirSync(SAVES).join(' '))
process.exit(0)
