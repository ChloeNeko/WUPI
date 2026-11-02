// Prints the app's current chat state and saves a screenshot. node engine/probe.mjs [js-expression]
import fs from 'node:fs'
const page = (await (await fetch('http://127.0.0.1:9222/json')).json()).find((t) => t.type === 'page' && t.url.includes('localhost'))
console.log('page:', page?.url)
const ws = new WebSocket(page.webSocketDebuggerUrl)
await new Promise((r) => ws.addEventListener('open', r, { once: true }))
let id = 0
const pending = new Map()
ws.addEventListener('message', (e) => { const m = JSON.parse(e.data); if (m.id && pending.has(m.id)) { pending.get(m.id)(m); pending.delete(m.id) } })
const cdp = (method, params = {}) => { const n = ++id; ws.send(JSON.stringify({ id: n, method, params })); return new Promise((r, j) => { pending.set(n, r); setTimeout(() => j(new Error('timeout ' + method)), 15000) }) }
const run = async (expr) => (await cdp('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true })).result?.result?.value
const expr = process.argv[2] || `JSON.stringify({ msgs: document.querySelectorAll('.chat-msg').length, ai: document.querySelectorAll('.chat-ai').length, dots: !!document.querySelector('.chat-dots'), sendDisabled: document.querySelector('.chat-send')?.disabled, cards: [...document.querySelectorAll('.chat-fate-title')].map(e => e.innerText), text: [...document.querySelectorAll('.chat-msg')].map(e => e.innerText.slice(0, 160)) })`
console.log(await run(expr))
const m = await cdp('Page.captureScreenshot', { format: 'png' })
fs.mkdirSync('C:/WUPI/engine/shots', { recursive: true })
fs.writeFileSync('C:/WUPI/engine/shots/probe.png', Buffer.from(m.result.data, 'base64'))
ws.close()
