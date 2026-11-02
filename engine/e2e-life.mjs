// UI test of New Life through the running dev app. Start the app with
// WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222, then: node engine/e2e-life.mjs
// Adds a throwaway card and story (already a turn in), dies, picks New Life, and checks the new
// story opens in the same world later on. Removes everything it added at the end.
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
      const page = (await (await fetch('http://127.0.0.1:9222/json')).json()).find((t) => t.type === 'page' && t.url.includes('localhost'))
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
const cdp = (method, params = {}) => { const n = ++id; ws.send(JSON.stringify({ id: n, method, params })); return new Promise((r) => pending.set(n, r)) }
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
const state = () => run(`JSON.stringify({ msgs: document.querySelectorAll('.chat-msg').length, ai: document.querySelectorAll('.chat-ai').length, busy: !!document.querySelector('.chat-dots'), cards: [...document.querySelectorAll('.chat-fate-title')].map(e => e.innerText) })`)

await connect()
await sleep(2000)
const CARD = 'e2e-life-card'
const CHAT = 'e2e-life-chat'
await idb(`
  const now = Date.now();
  const cards = (await get('wupi.cards.v1')) || [];
  st.put([...cards.filter(c => c.id !== '${CARD}'), { id: '${CARD}', kind: 'world', name: 'Grimhold', image: null,
    description: 'A ruined fortress where a red dragon sleeps in the lowest vault. To the south lies the kingdom of Vael, which the dragon has long threatened.',
    introductions: ['You stand at the broken gate of Grimhold.'], codex: [], createdAt: now, updatedAt: now }], 'wupi.cards.v1');
  const chats = (await get('wupi.chats.v1')) || [];
  st.put([{ id: '${CHAT}', cardId: '${CARD}', playerId: null, createdAt: now, updatedAt: now + 100000, messages: [
    { id: 'intro', role: 'narrator', versions: ['You stand at the broken gate of Grimhold.'], current: 0, intro: true },
    { id: 'p1', role: 'player', versions: ['I wake the dragon and challenge it with my rusty sword.'], current: 0 },
    { id: 'n1', role: 'narrator', versions: ['The dragon opens one molten eye. Before you can raise the sword, fire fills the vault and you are gone.'], current: 0 } ] },
    ...chats.filter(c => c.id !== '${CHAT}')], 'wupi.chats.v1');
`)
await run('location.reload()')
await sleep(1500)
await connect()
await sleep(4000)
await run(`(() => { const b = [...document.querySelectorAll('button')].find(b => /continue/i.test((b.textContent || '') + (b.getAttribute('aria-label') || ''))); b && b.click() })()`)
await sleep(4000)

await run('window.__wupiDevKill()')
await sleep(2000)
console.log('dead:', await state())
await run(`document.querySelector('.chat-fate-btn.is-life').click()`)
await sleep(800)
if (await run(`document.querySelectorAll('.chat-life-menu .menu-item').length`)) await run(`document.querySelector('.chat-life-menu .menu-item').click()`)

// Epilogue, then the new story opens and its narrator writes the opening.
let newChat = null
for (let i = 0; i < 240 && !newChat; i++) {
  await sleep(1000)
  newChat = await idb(`return ((await get('wupi.chats.v1')) || []).find(c => c.legacy && c.legacy.fromChat === '${CHAT}') || null`)
}
console.log('new story:', newChat ? JSON.stringify({ id: newChat.id, elapsed: newChat.legacy.elapsed, previousName: newChat.legacy.previousName, epilogue: newChat.legacy.epilogue.slice(0, 160) }) : 'none')
for (let i = 0; i < 240; i++) {
  await sleep(1000)
  const s = JSON.parse(await state())
  if (s.ai >= 1 && !s.busy) break
}
await sleep(3000)
await shot('life-opening')
console.log('opening shown:', await state())
console.log('opening text:', await run(`(document.querySelector('.chat-ai .chat-text') || {}).innerText?.slice(0, 400)`))

// Clean up both stories and the card.
await idb(`
  st.put(((await get('wupi.chats.v1')) || []).filter(c => c.id !== '${CHAT}' && !(c.legacy && c.legacy.fromChat === '${CHAT}')), 'wupi.chats.v1');
  st.put(((await get('wupi.cards.v1')) || []).filter(c => c.id !== '${CARD}'), 'wupi.cards.v1');
`)
await run('location.reload()')
console.log('cleaned up', newChat?.id ?? '')
ws.close()
