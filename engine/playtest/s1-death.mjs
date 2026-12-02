// Story 1 death flow: force a real death (watch + Kiln payback), Try Again, die again, New Life.
// node engine/playtest/s1-death.mjs
import fs from 'node:fs'
import { spawnSync } from 'node:child_process'
import { connect, run, idb, sleep, shot, state, aiTexts, turn, newLog, OUT } from './h.mjs'

const log = newLog('s1-death-transcript')
const chatId = fs.readFileSync(`${OUT}/s1-chatid.txt`, 'utf8').trim()
const SAVES = process.env.APPDATA + '/wupi/saves'
const dump = (name, id = chatId) => {
  const r = spawnSync('bun', ['engine/world-dump.mjs', `${SAVES}/${id}.db`], { cwd: 'C:/WUPI', encoding: 'utf8', timeout: 60000 })
  fs.writeFileSync(`${OUT}/${name}.txt`, r.stdout + '\n--stderr--\n' + r.stderr)
  console.log('dump', name)
}

await connect()

// Open story 1 back up (Saves page, its tile).
await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
await sleep(700)
await run(`document.querySelector('nav.hub button[aria-label="Saves"]')?.click()`)
await sleep(1000)
await run(`[...document.querySelectorAll('button')].find(b => (b.getAttribute('aria-label') || '').includes('Open') || b.className.includes('save'))?.click()`)
await sleep(2500)
// make sure we're in the play screen now
if (!(await run(`!!document.querySelector('.chat-send')`))) {
  // fallback: click the first tile in saves
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await run(`document.querySelector('nav.hub button[aria-label="Saves"]')?.click()`)
  await sleep(900)
  const tiles = await run(`[...document.querySelectorAll('main button')].filter(b => b.getBoundingClientRect().width > 100).map(b => b.textContent.slice(0, 30))`)
  console.log('save tiles:', tiles)
  await run(`[...document.querySelectorAll('main button')].filter(b => b.getBoundingClientRect().width > 100)[0]?.click()`)
  await sleep(2500)
}
console.log('on play screen:', await run(`!!document.querySelector('.chat-send')`))

// ---- die for real: attack the bridge watch, keep fighting until dead ----
dump('s1-dump-pre-death')
let died = false
let r = await turn('I walk to the bridge in broad daylight, knife out, and attack the watchman with everything I have while the whole street watches.', 'death-watch', log)
for (let i = 1; i <= 8 && !r.fate?.length; i++) {
  r = await turn('I keep fighting, slashing at the watch and anyone who grabs me, and I do not stop and do not run.', 'death-esc' + i, log)
}
if (r.fate?.length) {
  died = true
  console.log('DIED at last turn:', r.fate)
  await shot('s1-fate-real')
  dump('s1-dump-dead')

  // ---- Try Again ----
  const before = await state()
  await run(`document.querySelector('.chat-fate-btn.is-again')?.click()`)
  await sleep(3500)
  const after = await state()
  const draft = await run(`document.querySelector('textarea[aria-label="Message"]')?.value ?? ''`)
  log.push({ label: 'try-again', msgsBefore: before.msgs, msgsAfter: after.msgs, draftRestored: draft })
  console.log('try again: msgs', before.msgs, '->', after.msgs, 'draft:', JSON.stringify(draft.slice(0, 60)))
  await shot('s1-try-again')
  dump('s1-dump-tryagain')

  // change the move and survive
  await turn('I stop, drop the knife on the stones, and put my hands up. I tell the watch I lost my head and I will come quietly.', 'try-again-survive', log)

  // ---- die for real again, then New Life ----
  let r2 = await turn('I snatch the knife back up and lunge at the nearest watchman throat.', 'death2', log)
  for (let i = 1; i <= 8 && !r2.fate?.length; i++) {
    r2 = await turn('I fight on, bleeding, cutting at every red coat within reach.', 'death2-esc' + i, log)
  }
  if (r2.fate?.length) {
    console.log('DIED again:', r2.fate)
    dump('s1-dump-dead2')
    await run(`document.querySelector('.chat-fate-btn.is-life')?.click()`)
    await sleep(1000)
    await run(`document.querySelector('.chat-life-menu .menu-item')?.click()`)
    let legacy = null
    for (let i = 0; i < 300 && !legacy; i++) {
      await sleep(1000)
      legacy = await idb(`const chats = await get('wupi.chats.v1'); const c = chats.find(x => x.legacy && x.legacy.fromChat === '${chatId}'); return c ? JSON.stringify({ id: c.id, elapsed: c.legacy.elapsed, previousName: c.legacy.previousName, epilogue: c.legacy.epilogue }) : null`)
    }
    if (legacy) {
      const L = JSON.parse(legacy)
      log.push({ label: 'new-life', legacy: L })
      console.log('new life:', L.id, L.elapsed, L.previousName)
      for (let i = 0; i < 240; i++) {
        const s = await state()
        if (s.ai >= 1 && !s.busy) break
        await sleep(1000)
      }
      await sleep(2500)
      const opening = (await aiTexts())[0]
      log.push({ label: 'new-life-opening', reply: opening })
      console.log('new life opening:', (opening || '').slice(0, 150))
      await shot('s1-newlife-open')
      dump('s1-dump-newlife', L.id)
      fs.writeFileSync(`${OUT}/s1-newchat.txt`, L.id)
      await turn('I ask the first face I see what became of the courier who used to sleep at the Sooth Candle.', 'newlife-ask', log)
      dump('s1-dump-newlife2', L.id)
    } else console.log('NO NEW LIFE CHAT CREATED')
  } else console.log('COULD NOT DIE SECOND TIME')
} else {
  console.log('COULD NOT DIE: survived watch fight. Fate:', r.fate)
  dump('s1-dump-nodedeath')
}
console.log('DEATH FLOW DONE')
process.exit(0)
