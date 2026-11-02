// End to end test of the turn pipeline through the running dev app: story setup (Crafter and
// Cartographer), words only turns, the interpreter, shopping, a clicked Director choice, walking
// into a place built ahead of time, a journey, the referee, GM notes, the narrator, the tracker. Start the app with
// WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222 and its output in
// engine/dev.log, then: node engine/e2e-interpreter.mjs
// Adds a throwaway card and story, plays a few turns, prints each turn's GM note and the
// interpreter and tracker log lines, rerolls once (the outcome must not change), and removes
// everything it added at the end (story files included).
import { execSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'

const SHOTS = 'C:/WUPI/engine/shots'
const LOG = 'C:/WUPI/engine/dev.log'
const STORIES = path.join(process.env.APPDATA, 'wupi', 'ai', 'stories')
fs.mkdirSync(SHOTS, { recursive: true })
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

let ws
let id = 0
const pending = new Map()
async function connect() {
  for (let i = 0; i < 90; i++) {
    try {
      const targets = await (await fetch('http://127.0.0.1:9222/json')).json()
      const page = targets.find((t) => t.type === 'page' && t.url.includes('localhost'))
      if (page) {
        ws = new WebSocket(page.webSocketDebuggerUrl)
        await new Promise((r) => ws.addEventListener('open', r, { once: true }))
        ws.addEventListener('message', (e) => {
          const m = JSON.parse(e.data)
          if (m.id && pending.has(m.id)) { pending.get(m.id)(m); pending.delete(m.id) }
        })
        return
      }
    } catch {}
    await sleep(1000)
  }
  throw new Error('no app')
}
function cdp(method, params = {}) {
  const n = ++id
  ws.send(JSON.stringify({ id: n, method, params }))
  return new Promise((r) => pending.set(n, r))
}
async function run(expr) {
  const m = await cdp('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true })
  if (m.result?.exceptionDetails) throw new Error(JSON.stringify(m.result.exceptionDetails).slice(0, 600))
  return m.result?.result?.value
}
async function shot(name) {
  const m = await cdp('Page.captureScreenshot', { format: 'png' })
  fs.writeFileSync(`${SHOTS}/${name}.png`, Buffer.from(m.result.data, 'base64'))
}
const idb = (body) => run(`new Promise((res, rej) => {
  const req = indexedDB.open('keyval-store');
  req.onsuccess = () => {
    const db = req.result; const tx = db.transaction('keyval', 'readwrite'); const st = tx.objectStore('keyval');
    const get = (k) => new Promise((r) => { const g = st.get(k); g.onsuccess = () => r(g.result) });
    (async () => { ${body} })().then((v) => { tx.oncomplete = () => res(v); }, rej);
  };
  req.onerror = () => rej(req.error);
})`)
/** Waits until the narrator is done writing and the background work after it has settled. */
async function idle(label) {
  let stable = 0
  let prev = ''
  for (let i = 0; i < 300; i++) {
    await sleep(1000)
    const s = await run(`(() => { const d = !!document.querySelector('.chat-dots'); const a = [...document.querySelectorAll('.chat-ai')].pop(); return (d ? 'busy:' : '') + (a ? a.innerText.length : 0) })()`)
    if (!s.startsWith('busy') && s === prev) { if (++stable >= 3) return } else stable = 0
    prev = s
  }
  throw new Error('timeout waiting: ' + label)
}
const type = (text) => run(`(() => {
  const el = document.querySelector('.chat-input');
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(el, ${JSON.stringify(text)});
  el.dispatchEvent(new Event('input', { bubbles: true }));
})()`)
const click = (sel) => run(`(() => { const b = document.querySelector(${JSON.stringify(sel)}); if (!b) return false; b.click(); return true })()`)
const lastAi = () => run(`([...document.querySelectorAll('.chat-ai .chat-text')].pop() || {}).innerText || ''`)
// PowerShell's *> redirect writes UTF-16, everything else UTF-8.
const log = () => {
  if (!fs.existsSync(LOG)) return ''
  const b = fs.readFileSync(LOG)
  const text = b[0] === 0xff && b[1] === 0xfe ? b.toString('utf16le') : b.toString('utf8')
  return text.replace(/\x1b\[[0-9;]*m/g, '')
}
const pipelineLines = (from) =>
  log()
    .slice(from)
    .split(/\r?\n/)
    .filter((l) => /\[ai\] (interpreter|tracker|narrator|director choice|words only|story setup|built |cartographer|crafter|prefetch|encounter|journey|couldn't|.*paused)/.test(l))
/** Back into the story if something sent the app to the home screen. */
async function ensurePlay() {
  if (await run(`!!document.querySelector('.chat-input')`)) return
  console.log('  (app was on another screen, going back into the story)')
  await run(`(() => { const b = [...document.querySelectorAll('button')].find(b => /continue/i.test((b.textContent || '') + (b.getAttribute('aria-label') || ''))); if (b) b.click(); return !!b })()`)
  for (let i = 0; i < 30 && !(await run(`!!document.querySelector('.chat-input')`)); i++) await sleep(500)
}
/** Waits for the tracker to finish with the newest reply (it runs after the narrator is done). */
async function trackerDone(from) {
  for (let i = 0; i < 120; i++) {
    if (/\[ai\] tracker (applied|gave up)/.test(log().slice(from))) return
    await sleep(1000)
  }
}
function notes(chat) {
  const f = path.join(STORIES, `${chat}.json`)
  if (!fs.existsSync(f)) return {}
  return JSON.parse(fs.readFileSync(f, 'utf8')).notes || {}
}
/** The GM note of the newest player message (notes are keyed "<message id>:<text hash>"). */
async function latestNote(chat) {
  const pid = await idb(`return ((await get('wupi.chats.v1')) || []).find(c => c.id === '${chat}').messages.filter(m => m.role === 'player').pop()?.id`)
  const hit = Object.entries(notes(chat)).find(([k]) => k.startsWith(pid + ':'))
  return hit ? hit[1].text : '(none)'
}

const CARD = 'e2e-interp-card'
const CHAT = 'e2e-interp-chat'
const INTRO = 'Rain hammers the shutters of the Drowned Lantern. Behind the bar, Oda the barkeep polishes a mug and watches you over its rim. A thick ledger sits on the shelf behind her, next to a stub of tallow candle. In the corner, a watchman named Pell nurses an ale.'

const runStart = log().length
await connect()
await sleep(2000)
// Out of the way: the window goes to the tray (the page keeps running hidden), so it can't cover
// whatever else is on screen or catch stray clicks.
await run(`window.__TAURI_INTERNALS__.invoke('app_sleep').catch(() => {})`)
// Leftovers from a run that didn't finish (its world file would carry over).
await run(`window.__TAURI_INTERNALS__.invoke('ai_story_delete', { chatId: '${CHAT}' }).catch(() => {})`)
await idb(`
  const now = Date.now();
  const cards = (await get('wupi.cards.v1')) || [];
  st.put([...cards.filter(c => c.id !== '${CARD}'), { id: '${CARD}', kind: 'world', name: 'Harrowmere', image: null,
    description: 'Harrowmere is a rain soaked harbor town on a cold northern coast, in an age of sail, lanterns and swords. Ships have been going missing on calm nights.',
    introductions: [${JSON.stringify(INTRO)}], codex: [], createdAt: now, updatedAt: now }], 'wupi.cards.v1');
  const chats = (await get('wupi.chats.v1')) || [];
  st.put([{ id: '${CHAT}', cardId: '${CARD}', playerId: null, messages: [{ id: 'intro', role: 'narrator', versions: [${JSON.stringify(INTRO)}], current: 0, intro: true }], createdAt: now, updatedAt: now + 100000 },
    ...chats.filter(c => c.id !== '${CHAT}')], 'wupi.chats.v1');
`)
await run('location.reload()')
await sleep(1500)
await connect()
await sleep(4000)
console.log('continue clicked:', await run(`(() => { const b = [...document.querySelectorAll('button')].find(b => /continue/i.test((b.textContent || '') + (b.getAttribute('aria-label') || ''))); if (b) b.click(); return !!b })()`))
await sleep(3000)

// Story setup runs when the story opens: wait for it to show up in the log.
for (let i = 0; i < 90 && !/\[ai\] story setup/.test(log().slice(runStart)); i++) await sleep(1000)
for (const l of pipelineLines(runStart).filter((l) => /setup|crafter|cartographer/.test(l))) console.log('  ' + l.trim())

async function playTurn(label, said) {
  await ensurePlay()
  const start = log().length
  if (said !== null) await type(said)
  await click('.chat-send')
  await idle(label)
  await trackerDone(start)
  console.log(`\n===== ${label}: ${said ?? '(clicked choice)'}`)
  for (const l of pipelineLines(start)) console.log('  ' + l.trim())
  console.log('  GM NOTE:', JSON.stringify(await latestNote(CHAT)))
  console.log('  NARRATOR:', (await lastAi()).slice(0, 400).replace(/\n+/g, ' '))
}

await playTurn('TURN 1 gesture and words', 'I shake the rain off my coat, take a stool at the bar and say, "Evening, Oda. Quiet night?"')
await playTurn('TURN 2 words only', '"Pell, you look like a man who could use a quiet drink somewhere else. Go walk your rounds before I walk you out myself."')
await playTurn('TURN 3 buy', 'I ask Oda for a pint of ale and pay her for it.')
await playTurn('TURN 4 haggle and buy', 'I haggle with Oda over the price of a hot meal, then buy one.')

// A Director choice, clicked and sent unedited: no interpreter call.
await ensurePlay()
const wasOpen = await run(`document.querySelector('.chat-tab')?.getAttribute('aria-expanded') === 'true'`)
if (!wasOpen) await click('.chat-tab')
for (let i = 0; i < 120 && !(await run(`document.querySelectorAll('.chat-opt').length`)); i++) await sleep(1000)
const options = await run(`[...document.querySelectorAll('.chat-opt')].map(b => b.innerText.trim())`)
console.log('\n===== DIRECTOR CHOICES')
for (const o of options || []) console.log('  - ' + o.replace(/\n+/g, ' '))
if (options?.length) {
  await click('.chat-opt')
  let prev = ''
  for (let i = 0; i < 60; i++) {
    await sleep(500)
    const v = await run(`document.querySelector('.chat-input').value`)
    if (v && v === prev) break
    prev = v
  }
  await playTurn('TURN 5 director choice', null)
}
await click('.chat-tab')
if (wasOpen) await click('.chat-tab')

// Walking out into a place the Cartographer built while the player read. Give it a reader's pause.
for (let i = 0; i < 45; i++) await sleep(1000)
const exitsLine = pipelineLines(runStart).filter((l) => /built /.test(l))
console.log('\n===== PLACES BUILT AHEAD SO FAR')
for (const l of exitsLine) console.log('  ' + l.trim())
await playTurn('TURN 6 leave', 'I finish up, step away from the bar and walk out the front door into the street.')
await playTurn('TURN 7 journey', 'I set out on foot for Saltmarsh, the wool village up the coast.')

// A reroll of the narrator's last reply must keep the outcome: no new interpreter call.
await ensurePlay()
const beforeReroll = log().length
const noteBefore = JSON.stringify(notes(CHAT))
await click('[aria-label="Reroll"]')
await idle('reroll')
const rerollLines = pipelineLines(beforeReroll)
console.log('\n===== REROLL')
for (const l of rerollLines) console.log('  ' + l.trim())
console.log('  turn resolved again:', rerollLines.some((l) => /\[ai\] (interpreter|director choice|words only):/.test(l)), '(should be false)')
console.log('  notes unchanged:', JSON.stringify(notes(CHAT)) === noteBefore, '(should be true)')
console.log('  fate card:', await run(`document.querySelectorAll('.chat-fate').length`))

// The world as the engine sees it now.
console.log('\n===== WORLD')
try {
  console.log(execSync(`bun C:/WUPI/engine/world-dump.mjs ${CHAT}`, { encoding: 'utf8' }))
} catch (e) {
  console.log('world dump failed:', e.message)
}

// Clean up: the story's files through the app, then the chat and card.
await run(`window.__TAURI_INTERNALS__.invoke('ai_story_close', { chatId: '${CHAT}' }).catch(() => {})`)
await idb(`
  st.put(((await get('wupi.chats.v1')) || []).filter(c => c.id !== '${CHAT}'), 'wupi.chats.v1');
  st.put(((await get('wupi.cards.v1')) || []).filter(c => c.id !== '${CARD}'), 'wupi.cards.v1');
`)
await run('location.reload()')
await sleep(2000)
await connect()
await run(`window.__TAURI_INTERNALS__.invoke('ai_story_delete', { chatId: '${CHAT}' })`)
console.log('\ncleaned up')
ws.close()
