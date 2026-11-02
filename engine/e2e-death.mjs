// UI test of the death flow, version cycling and the spam failsafe, through the running dev app.
// Start the app with WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222, then:
//   node engine/e2e-death.mjs
// Adds a throwaway card and story, plays it, and removes both at the end.
import fs from 'node:fs'

const SHOTS = 'C:/WUPI/engine/shots'
fs.mkdirSync(SHOTS, { recursive: true })
const sleep = (ms) => new Promise((r) => setTimeout(r, ms))

let ws
let id = 0
const pending = new Map()
async function connect() {
  for (let i = 0; i < 60; i++) {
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
  console.log('shot', name)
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
/** Waits until the narrator is done writing. */
async function idle(label) {
  let stable = 0
  let prev = ''
  for (let i = 0; i < 240; i++) {
    await sleep(1000)
    const s = await run(`(() => { const d = !!document.querySelector('.chat-dots'); const a = [...document.querySelectorAll('.chat-ai')].pop(); return (d ? 'busy:' : '') + (a ? a.innerText.length : 0) })()`)
    if (!s.startsWith('busy') && s === prev) { if (++stable >= 2) return } else stable = 0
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
const count = (sel) => run(`document.querySelectorAll(${JSON.stringify(sel)}).length`)

await connect()
await sleep(3000)
const CARD = 'e2e-death-card'
const CHAT = 'e2e-death-chat'
await idb(`
  const now = Date.now();
  const cards = (await get('wupi.cards.v1')) || [];
  st.put([...cards.filter(c => c.id !== '${CARD}'), { id: '${CARD}', kind: 'world', name: 'Grimhold', image: null,
    description: 'A ruined fortress where a red dragon sleeps in the lowest vault. Adventurers come for its hoard and rarely leave.',
    introductions: ['You stand at the broken gate of Grimhold. Somewhere below, something enormous breathes.'], codex: [], createdAt: now, updatedAt: now }], 'wupi.cards.v1');
  const chats = (await get('wupi.chats.v1')) || [];
  st.put([{ id: '${CHAT}', cardId: '${CARD}', playerId: null, messages: [{ id: 'intro', role: 'narrator', versions: ['You stand at the broken gate of Grimhold. Somewhere below, something enormous breathes.'], current: 0, intro: true }], createdAt: now, updatedAt: now + 100000 },
    ...chats.filter(c => c.id !== '${CHAT}')], 'wupi.chats.v1');
`)
await run('location.reload()')
await sleep(1500)
await connect()
await sleep(4000)
console.log('continue clicked:', await run(`(() => { const b = [...document.querySelectorAll('button')].find(b => /continue/i.test((b.textContent || '') + (b.getAttribute('aria-label') || ''))); if (b) b.click(); return !!b })()`))
await sleep(2500)

// 1. A normal turn.
await type('I walk through the gate and head down the stairs toward the breathing.')
await click('.chat-send')
await idle('turn 1')
await shot('1-turn')

// 2. Reroll, with choices open, then cycle back: version 1's choices come back instantly.
const drawerOpen = await run(`document.querySelector('.chat-unit')?.classList.contains('is-open')`)
if (!drawerOpen) await click('.chat-tab')
for (let i = 0; i < 90 && (await count('.chat-opt')) < 3; i++) await sleep(1000)
const choices1 = await run(`[...document.querySelectorAll('.chat-opt')].map(b => b.innerText).join(' | ')`)
await click('[aria-label="Reroll"]')
await idle('reroll')
for (let i = 0; i < 90 && (await count('.chat-opt')) < 3; i++) await sleep(1000)
await click('[aria-label="Version 1"]')
const t0 = Date.now()
for (let i = 0; i < 50 && (await count('.chat-opt')) < 3; i++) await sleep(100)
const back = await run(`[...document.querySelectorAll('.chat-opt')].map(b => b.innerText).join(' | ')`)
console.log(`version 1 choices restored in ${Date.now() - t0} ms, same as before: ${back === choices1}`)
await shot('2-cycled')
await click('.chat-tab')

// 3. Death, then Try Again.
await run('window.__wupiDevKill()')
await sleep(1500)
await shot('3-dead')
console.log('fate card shown:', await count('.chat-fate'), 'send disabled:', await run(`document.querySelector('.chat-send').disabled`))
await click('.chat-fate-btn.is-again')
await sleep(1500)
console.log('after try again: messages', await count('.chat-msg'), 'draft:', await run(`document.querySelector('.chat-input').value`), 'fate card:', await count('.chat-fate'))
await shot('4-try-again')

// 4. Play again, die, give up: epilogue, then an afterword message.
await click('.chat-send')
await idle('turn again')
await run('window.__wupiDevKill()')
await sleep(1500)
await click('.chat-fate-btn.is-end')
await idle('epilogue')
await shot('5-epilogue')
await type('What happened to the dragon after that?')
await click('.chat-send')
await idle('afterword')
await shot('6-afterword')

// 5. Spam: ten narrator calls at once for one story. Only the last should finish.
const spam = await run(`(async () => {
  const core = await import('/node_modules/@tauri-apps/api/core.js');
  const story = { chatId: 'e2e-spam', card: { kind: 'world', name: 'Grimhold', description: 'x', cast: null }, members: [], player: { name: 'Rook', description: '' }, codex: [],
    profile: { pronouns: '', tone: 'balanced', perspective: 'second', length: 'short' }, history: [{ id: 'p1', role: 'player', text: 'I look around.', afterword: false, epilogue: false }], rerollOf: null };
  const runs = Array.from({ length: 10 }, (_, i) => {
    const ch = new core.Channel(); let text = ''; ch.onmessage = (t) => { text += t };
    return core.invoke('ai_narrate', { story, job: 'spam-' + i, onText: ch }).then(() => text.length, (e) => 'err:' + e);
  });
  return Promise.all(runs);
})()`)
console.log('spam results (chars written per call):', JSON.stringify(spam))
console.log('status after spam:', JSON.stringify(await run(`window.__TAURI_INTERNALS__.invoke('ai_status')`)))

// Clean up the throwaway story and card.
await run(`window.__TAURI_INTERNALS__.invoke('ai_story_close', { chatId: '${CHAT}' })`)
await sleep(500)
await idb(`
  st.put(((await get('wupi.chats.v1')) || []).filter(c => c.id !== '${CHAT}'), 'wupi.chats.v1');
  st.put(((await get('wupi.cards.v1')) || []).filter(c => c.id !== '${CARD}'), 'wupi.cards.v1');
`)
await run('location.reload()')
console.log('cleaned up')
ws.close()
