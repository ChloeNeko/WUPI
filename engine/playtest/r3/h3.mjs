// Round 3 harness. Built on round 1/2's h.mjs with the round 3 brief's driver rules:
// - ONE selector, ONE click, every click logged (r2's `a?.click() || b?.click()` ran both).
// - Before sending: wait for .chat-dots gone, AI count settled, and the textarea holding the
//   FULL text (Director choices type themselves in over a moment).
// - Timing per turn: Send -> first narrator word, Send -> turn done.
// - Player DB location captured after every turn; [ai] lines tailed from r3/dev.log.
import fs from 'node:fs'
import { spawnSync } from 'node:child_process'

export const SHOTS = 'C:/WUPI/engine/shots'
export const OUT = 'C:/WUPI/engine/playtest/r3'
export const DEVL = `${OUT}/dev2.log`
export const CLICKS = `${OUT}/clicks.log`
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
  if (!m) {
    if (tries >= 2) throw new Error('cdp dead: ' + expr.slice(0, 80))
    await connect()
    await sleep(1500)
    return run(expr, tries + 1)
  }
  if (m.result?.exceptionDetails) throw new Error(JSON.stringify(m.result.exceptionDetails).slice(0, 800))
  return m.result?.result?.value
}

// ---------- the round 3 click rules ----------
const clickLog = (label, expr, extra = '') => {
  const line = `${new Date().toISOString()} CLICK ${label} :: ${expr}${extra ? ' :: ' + extra : ''}`
  fs.appendFileSync(CLICKS, line + '\n')
  console.log(line)
}
// ONE expression that resolves to ONE element, clicked once. Throws if it resolves to nothing.
export async function clickOnce(expr, label) {
  const ok = await run(`(() => { const el = ${expr}; if (!el) return false; el.click(); return true })()`)
  clickLog(label, expr, ok ? 'ok' : 'ELEMENT NOT FOUND')
  if (!ok) throw new Error('click target missing: ' + expr)
  return true
}
// A click that is allowed to miss (e.g. optional UI), still logged.
export async function tryClick(expr, label) {
  const ok = await run(`(() => { const el = ${expr}; if (!el) return false; el.click(); return true })()`)
  clickLog(label, expr, ok ? 'ok' : 'absent')
  return ok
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
  box: document.querySelector('textarea[aria-label="Message"]')?.value ?? null,
  lastAi: await (document.querySelector('.chat-ai:last-of-type .chat-text')?.innerText ?? null),
}))()`))

export const aiTexts = () => run(`(async () => [...document.querySelectorAll('.chat-ai .chat-text')].map(async e => await e.innerText))().then(a => Promise.all(a))`)
export const playerTexts = () => run(`(async () => [...document.querySelectorAll('.chat-player .chat-text')].map(async e => await e.innerText))().then(a => Promise.all(a))`)

// Set the box, then wait until the textarea holds EXACTLY the full text (a Director choice
// types itself in over a moment; never send the part typed so far). One send click, logged.
export async function sendText(text, label = 'send') {
  await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Message"]');
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    set.call(ta, ${JSON.stringify(text)});
    ta.dispatchEvent(new Event('input', { bubbles: true }));
  })()`)
  // wait for the full text to be in the box (choice typing may still be running)
  let boxOk = false
  for (let i = 0; i < 40; i++) {
    const v = await run(`document.querySelector('textarea[aria-label="Message"]')?.value ?? ''`)
    if (v === text) { boxOk = true; break }
    await sleep(750)
  }
  if (!boxOk) {
    const v = await run(`document.querySelector('textarea[aria-label="Message"]')?.value ?? ''`)
    throw new Error(`box never held full text (got ${JSON.stringify(v.slice(0, 120))}... of ${text.length} chars)`)
  }
  await sleep(150)
  await clickOnce(`document.querySelector('.chat-send')`, `SEND ${label}`)
}

const writing = () => run(`!!document.querySelector('.chat-dots') || [...document.querySelectorAll('article[aria-label]')].some(a => (a.getAttribute('aria-label') || '').includes('Is Writing'))`)

export async function waitIdle(wantAi, timeoutMs = 330000) {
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

// ---------- read-only DB helpers ----------
export function sqlq(chatId, sql) {
  const db = `${process.env.APPDATA}/wupi/saves/${chatId}.db`
  const r = spawnSync('bun', ['-e', `
    const { Database } = require('bun:sqlite');
    const db = new Database(process.argv[1], { readonly: true });
    console.log(JSON.stringify(db.query(process.argv[2]).all()));
  `, db, sql], { encoding: 'utf8', timeout: 30000 })
  if (r.status !== 0) return { error: (r.stderr || r.stdout).slice(0, 400) }
  try { return JSON.parse(r.stdout) } catch { return { error: r.stdout.slice(0, 400) } }
}
export const playerRow = (chatId) => sqlq(chatId, "SELECT id, name, location_id, tier, health, alive, stamina FROM entities WHERE kind='player'")[0] ?? null
export const locName = (chatId, id) => id == null ? null : sqlq(chatId, 'SELECT id, name, kind, parent_id FROM locations WHERE id=' + id)[0] ?? null
export const whereIs = (chatId) => {
  const p = playerRow(chatId)
  if (!p) return { error: 'no player row' }
  const l = locName(chatId, p.location_id)
  let chain = []
  let cur = l
  while (cur && chain.length < 6) { chain.push(cur.name + ' (#' + cur.id + ',' + cur.kind + ')'); cur = cur.parent_id ? locName(chatId, cur.parent_id) : null }
  return { player: p.name, health: p.health, alive: p.alive, loc: l ? l.name : null, chain: chain.join(' < ') }
}
export const ledgerRows = (chatId) => sqlq(chatId, 'SELECT id, turn, from_account AS f, to_account AS t, amount, memo FROM ledger ORDER BY id')

// ---------- dev log tail (Tee-Object writes UTF-16LE with BOM; handle both) ----------
let logOff = 0
const decodeLog = (buf) => {
  if (buf.length >= 2 && buf[0] === 0xff && buf[1] === 0xfe) return buf.subarray(2).toString('utf16le')
  return buf.toString('utf8')
}
export function devLines(reset = false, filter = '[ai]') {
  let size = 0
  try { size = fs.statSync(DEVL).size } catch { return [] }
  if (reset || size < logOff) logOff = 0
  const fd = fs.openSync(DEVL, 'r')
  const buf = Buffer.alloc(Math.max(0, size - logOff))
  fs.readSync(fd, buf, 0, buf.length, logOff)
  fs.closeSync(fd)
  logOff = size
  return decodeLog(buf).split(/\r\n|\r|\n/).filter((l) => l.includes(filter))
}

// The last completed AI text (placeholders have aria-label; real messages don't).
const realLastText = () => run(`(() => { const t = [...document.querySelectorAll('.chat-msg.chat-ai:not([aria-label]) .chat-text')].pop(); return t ? t.innerText : '' })()`)

// One timed turn. Waits for the previous turn to settle (dots gone, AI count stable),
// confirms the box held the full text, sends once, and records:
//   tFirst: Send -> the new AI message's first visible text
//   tDone:  Send -> turn settled (no dots, text stable, count +1 or fate)
// plus the reply, the [ai] log lines for the turn, and the player's DB row after.
export async function timedTurn(text, label, log, chatIdOf, opts = {}) {
  await waitIdle(0, 180000)
  const before = await state()
  const want = before.ai + 1
  const wantP = before.player + 1
  const t0 = Date.now()
  // in-page observer for first visible word of the new AI message
  await run(`(() => {
    window.__tTurn = { t0: performance.now(), first: null, done: null, events: [] }
    const check = () => {
      const msgs = [...document.querySelectorAll('.chat-msg.chat-ai:not([aria-label]) .chat-text')]
      if (msgs.length >= ${want} && window.__tTurn.first === null) {
        const t = msgs[msgs.length - 1]
        if (t && t.innerText.trim().length > 0) window.__tTurn.first = performance.now() - window.__tTurn.t0
      }
    }
    if (window.__tTurn.obs) window.__tTurn.obs.disconnect()
    window.__tTurn.obs = new MutationObserver(check); window.__tTurn.obs.observe(document.body, { childList: true, subtree: true, characterData: true })
    check()
  })()`)
  await sendText(text, label)
  let sentOk = false
  for (let i = 0; i < 12; i++) {
    const s = await state()
    if (s.player >= wantP || s.fate?.length) { sentOk = true; break }
    await sleep(1500)
    if (i === 5) clickLog(`RE-SEND ${label} (player msg count not rising)`, 'retry check', `player=${(await state()).player}/${wantP}`)
  }
  if (!sentOk && !opts.allowNoSend) throw new Error(`send never landed: ${label}`)
  const r = await waitIdle(want, 330000)
  const ms = Date.now() - t0
  const timing = await run(`window.__tTurn ? Math.round(window.__tTurn.first ?? -1) : -1`)
  const tFirst = timing >= 0 ? timing / 1000 : null
  let reply = null
  if (!r.timedOut) {
    let a = '', b = null
    for (let i = 0; i < 8 && a !== b; i++) {
      if (b !== null) a = b
      b = (await aiTexts()).slice(-1)[0] ?? ''
      if (a !== b) await sleep(1500)
    }
    reply = b || null
  }
  const ai = devLines().filter((l) => l.includes('[ai]'))
  let loc = null
  const cid = chatIdOf?.()
  if (cid) loc = whereIs(cid)
  const tDone = Math.round((Date.now() - t0) / 10) / 100
  log.push({ label, text, tFirst, tDone, reply, error: r.error ?? null, fate: r.fate ?? null, timedOut: r.timedOut ?? false, loc, engine: ai, at: new Date().toISOString() })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  console.log(`[${label}] first=${tFirst === null ? '?' : tFirst.toFixed(1)}s done=${tDone.toFixed(1)}s ${r.timedOut ? 'TIMEOUT' : r.error ? 'ERROR:' + r.error : r.fate ? 'FATE:' + r.fate : ''} @${loc?.loc ?? '?'} :: ${(reply || '').slice(0, 110).replace(/\n/g, ' ')}`)
  if (ai.length) for (const l of ai.slice(0, 6)) console.log('   ' + l.slice(0, 190))
  return { reply, ms, tFirst, tDone, ...r }
}

export const newLog = (file) => { const log = []; log.file = file; return log }

// Progress markers so phase scripts can resume.
export const prog = (name) => {
  const p = `${OUT}/${name}.progress.json`
  return {
    done: new Set(fs.existsSync(p) ? JSON.parse(fs.readFileSync(p, 'utf8')) : []),
    save(m) { this.done.add(m); fs.writeFileSync(p, JSON.stringify([...this.done])) },
  }
}
