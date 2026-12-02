// Shared CDP harness for the playtest. node engine/playtest/h.mjs not used directly;
// import from the play scripts. See playtest.md.
import fs from 'node:fs'

export const SHOTS = 'C:/WUPI/engine/shots'
export const OUT = 'C:/WUPI/engine/playtest'
fs.mkdirSync(SHOTS, { recursive: true })
export const sleep = (ms) => new Promise((r) => setTimeout(r, ms))
let ws
let mid = 0
const pending = new Map()

export async function connect() {
  for (let i = 0; i < 90; i++) {
    try {
      const page = (await (await fetch('http://127.0.0.1:9222/json')).json()).find((t) => t.type === 'page' && t.url.includes('localhost'))
      if (page) {
        if (ws) try { ws.close() } catch {}
        ws = new WebSocket(page.webSocketDebuggerUrl)
        await new Promise((r) => { ws.addEventListener('open', r, { once: true }); ws.addEventListener('error', r, { once: true }) })
        ws.addEventListener('message', (e) => {
          const m = JSON.parse(e.data)
          if (m.id && pending.has(m.id)) { pending.get(m.id)(m); pending.delete(m.id) }
        })
        return true
      }
    } catch {}
    await sleep(1000)
  }
  throw new Error('no app on 9222')
}
const cdp = (method, params = {}) => {
  const n = ++mid
  ws.send(JSON.stringify({ id: n, method, params }))
  return new Promise((r) => {
    const t = setTimeout(() => { pending.delete(n); r(null) }, 25000)
    pending.set(n, (m) => { clearTimeout(t); r(m) })
  })
}
export async function run(expr, tries = 0) {
  let m = await cdp('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true })
  if (!m) { // ws died or timed out: reconnect and retry
    if (tries >= 2) throw new Error('cdp dead: ' + expr.slice(0, 80))
    await connect()
    await sleep(1500)
    return run(expr, tries + 1)
  }
  if (m.result?.exceptionDetails) throw new Error(JSON.stringify(m.result.exceptionDetails).slice(0, 800))
  return m.result?.result?.value
}
export async function shot(name) {
  const m = await cdp('Page.captureScreenshot', { format: 'png' })
  fs.writeFileSync(`${SHOTS}/${name}.png`, Buffer.from(m.result.data, 'base64'))
  return `${SHOTS}/${name}.png`
}
export const idb = (body) => run(`new Promise((res, rej) => {
  const req = indexedDB.open('keyval-store');
  req.onsuccess = () => {
    const db = req.result; const tx = db.transaction('keyval', 'readwrite'); const st = tx.objectStore('keyval');
    const get = (k) => new Promise((r) => { const g = st.get(k); g.onsuccess = () => r(g.result) });
    (async () => { ${body} })().then((v) => { tx.oncomplete = () => res(v); }, rej);
  };
  req.onerror = () => rej(req.error);
})`)
export const state = async () => JSON.parse(await run(`(async () => JSON.stringify({
  msgs: document.querySelectorAll('.chat-msg').length,
  ai: document.querySelectorAll('.chat-ai').length,
  player: document.querySelectorAll('.chat-player').length,
  busy: !!document.querySelector('.chat-dots'),
  fate: [...document.querySelectorAll('.chat-fate-title')].map(e => e.textContent),
  err: [...document.querySelectorAll('.chat-fate.is-error .chat-fate-title')].map(e => e.textContent),
  lastAi: await (document.querySelector('.chat-ai:last-of-type .chat-text')?.innerText ?? null),
}))()`))

// The AI messages as text, in order (intro included).
export const aiTexts = () => run(`(async () => [...document.querySelectorAll('.chat-ai .chat-text')].map(async e => await e.innerText))().then(a => Promise.all(a))`)
export const playerTexts = () => run(`(async () => [...document.querySelectorAll('.chat-player .chat-text')].map(async e => await e.innerText))().then(a => Promise.all(a))`)

export async function sendText(text) {
  await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Message"]');
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    set.call(ta, ${JSON.stringify(text)});
    ta.dispatchEvent(new Event('input', { bubbles: true }));
  })()`)
  await sleep(120)
  await run(`document.querySelector('.chat-send').click()`)
}

// True while a narrator message is still streaming or queued (dots or the Is Writing placeholder).
const writing = () => run(`!!document.querySelector('.chat-dots') || [...document.querySelectorAll('article[aria-label]')].some(a => (a.getAttribute('aria-label') || '').includes('Is Writing'))`)

// Wait until nothing is running: no dots, no Is Writing placeholder, and the last AI
// text stable across polls (it grows while the narrator streams). wantAi 0 = just settle.
export async function waitIdle(wantAi, timeoutMs = 300000) {
  const t0 = Date.now()
  let prevText = null
  let stableSince = 0
  let last = null
  while (Date.now() - t0 < timeoutMs) {
    last = await state()
    if (last.err?.length) return { ms: Date.now() - t0, error: last.err, st: last }
    const busyNow = await writing()
    const txt = last.lastAi ?? ''
    if (prevText !== txt) { stableSince = Date.now(); prevText = txt }
    const stable = Date.now() - stableSince > 2500
    if (!busyNow && stable && last.ai >= wantAi && (wantAi === 0 || txt.length > 0)) {
      if (last.fate?.length) return { ms: Date.now() - t0, fate: last.fate, st: last }
      return { ms: Date.now() - t0, st: last }
    }
    if (last.fate?.length && !busyNow && stable) return { ms: Date.now() - t0, fate: last.fate, st: last }
    await sleep(1500)
  }
  return { ms: Date.now() - t0, timedOut: true, st: last }
}

// Play one turn. Waits for the previous turn to settle, confirms the send landed.
export async function turn(text, label, log) {
  await waitIdle(0, 180000)
  const before = await state()
  const want = before.ai + 1
  const wantP = before.player + 1
  const t0 = Date.now()
  await sendText(text)
  for (let i = 0; i < 12; i++) {
    const s = await state()
    if (s.player >= wantP || s.fate?.length) break
    await sleep(1500)
    if (i % 3 === 2) await sendText(text) // full re-set + re-click
  }
  const r = await waitIdle(want, 330000)
  const ms = Date.now() - t0
  let reply = null
  if (!r.timedOut) {
    // the final text can re-render after the dots leave: require two stable reads
    let a = '', b = null
    for (let i = 0; i < 8 && a !== b; i++) {
      if (b !== null) a = b
      b = (await aiTexts()).slice(-1)[0] ?? ''
      if (a !== b) await sleep(1500)
    }
    reply = b || null
  }
  log.push({ label, text, ms, reply, error: r.error ?? null, fate: r.fate ?? null, timedOut: r.timedOut ?? false, at: new Date().toISOString() })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  console.log(`[${label}] ${Math.round(ms / 1000)}s ${r.timedOut ? 'TIMEOUT' : r.error ? 'ERROR:' + r.error : r.fate ? 'FATE:' + r.fate : (reply || '').slice(0, 90).replace(/\n/g, ' ')}`)
  return { reply, ms, ...r }
}

// transcript logger factory
export const newLog = (file) => { const log = []; log.file = file; return log }
