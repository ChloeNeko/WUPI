// End to end test of the AI commands through the running app's webview (dev only).
// Start the app with WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9222, then: node engine/e2e.mjs
const targets = await (await fetch('http://127.0.0.1:9222/json')).json()
const page = targets.find((t) => t.type === 'page')
const ws = new WebSocket(page.webSocketDebuggerUrl)
await new Promise((r) => ws.addEventListener('open', r, { once: true }))
let id = 0
const pending = new Map()
ws.addEventListener('message', (e) => {
  const m = JSON.parse(e.data)
  if (m.id && pending.has(m.id)) { pending.get(m.id)(m); pending.delete(m.id) }
})
async function run(expr) {
  const n = ++id
  ws.send(JSON.stringify({ id: n, method: 'Runtime.evaluate', params: { expression: expr, awaitPromise: true, returnByValue: true } }))
  const m = await new Promise((r) => pending.set(n, r))
  if (m.result?.exceptionDetails) throw new Error(JSON.stringify(m.result.exceptionDetails).slice(0, 800))
  return m.result?.result?.value
}

const story = (history) => ({
  chatId: 'e2e-test-story',
  card: { kind: 'world', name: 'Emberfall', description: 'A rain soaked river city of canals, guild towers and smugglers. Magic is rare and feared.', cast: null },
  members: [],
  player: { name: 'Rook', description: 'A wiry courier with a crooked smile and a borrowed coat.' },
  codex: [{ id: 'c1', keywords: ['Mara'], description: 'Mara runs the Drowned Lantern tavern and secretly fences stolen guild seals.' }],
  profile: { pronouns: 'They/Them', tone: 'balanced', perspective: 'second', length: 'short' },
  history,
})

const narrate = (history) => run(`(async () => {
  const { invoke, Channel } = window.__TAURI_INTERNALS__ ? { invoke: window.__TAURI_INTERNALS__.invoke, Channel: null } : {};
  const ch = new (await import('/node_modules/@tauri-apps/api/core.js')).Channel();
  let text = ''; ch.onmessage = (t) => { text += t };
  const t0 = performance.now();
  await window.__TAURI_INTERNALS__.invoke('ai_narrate', { story: ${JSON.stringify(story(history))}, job: crypto.randomUUID(), onText: ch });
  return { text, ms: Math.round(performance.now() - t0) };
})()`)

console.log('status:', await run(`window.__TAURI_INTERNALS__.invoke('ai_status')`))
const h = [
  { id: 'm0', role: 'narrator', text: 'The rain hammers the canal docks as your boat bumps against the pier of the Drowned Lantern.' },
  { id: 'm1', role: 'player', text: 'I tie off the boat, step inside and ask for Mara.' },
]
let r = await narrate(h)
console.log(`\n--- turn 1 (${r.ms} ms) ---\n${r.text}`)
const dash = /[‒-―]/.test(r.text)
console.log('dashes present:', dash)
h.push({ id: 'm2', role: 'narrator', text: r.text })
await run(`window.__TAURI_INTERNALS__.invoke('ai_prewarm', { story: ${JSON.stringify(story(h))} })`)
h.push({ id: 'm3', role: 'player', text: 'I lean on the bar. "Heard you deal in guild seals."' })
r = await narrate(h)
console.log(`\n--- turn 2 (${r.ms} ms) ---\n${r.text}`)
console.log('\n--- reroll turn 2 ---')
r = await narrate(h)
console.log(`(${r.ms} ms)\n${r.text}`)
h.push({ id: 'm4', role: 'narrator', text: r.text })
const choices = await run(`window.__TAURI_INTERNALS__.invoke('ai_director', { story: ${JSON.stringify(story(h))}, job: crypto.randomUUID() })`)
console.log('\n--- choices ---\n', choices)
const sel = r.text.split(/(?<=[.!?])\s/)[0]
const rw = await run(`window.__TAURI_INTERNALS__.invoke('ai_author', { story: ${JSON.stringify(story(h.slice(0, -1)))}, passage: { before: '', selected: ${JSON.stringify(sel)}, after: ${JSON.stringify(r.text.slice(sel.length))} }, instructions: 'make it more ominous' })`)
console.log('\n--- rewrite ---\nfrom:', sel, '\nto:  ', rw)
const emb = await run(`window.__TAURI_INTERNALS__.invoke('ai_embed', { texts: ['who fences guild seals', 'Mara fences stolen guild seals at the Drowned Lantern.', 'The weather in the mountains was cold.'], kind: 'document' }).then(v => v.map(x => x.length))`)
console.log('\nembed dims:', emb)
await run(`window.__TAURI_INTERNALS__.invoke('ai_story_close', { chatId: 'e2e-test-story' })`)
console.log('closed (slot saved)')
ws.close()
