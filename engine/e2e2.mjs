// Slot restore + long story window test through the running app (dev only). node engine/e2e2.mjs
const targets = await (await fetch('http://127.0.0.1:9222/json')).json()
const ws = new WebSocket(targets.find((t) => t.type === 'page').webSocketDebuggerUrl)
await new Promise((r) => ws.addEventListener('open', r, { once: true }))
let id = 0
const pending = new Map()
ws.addEventListener('message', (e) => { const m = JSON.parse(e.data); if (m.id && pending.has(m.id)) { pending.get(m.id)(m); pending.delete(m.id) } })
async function run(expr) {
  const n = ++id
  ws.send(JSON.stringify({ id: n, method: 'Runtime.evaluate', params: { expression: expr, awaitPromise: true, returnByValue: true } }))
  const m = await new Promise((r) => pending.set(n, r))
  if (m.result?.exceptionDetails) throw new Error(JSON.stringify(m.result.exceptionDetails).slice(0, 800))
  return m.result?.result?.value
}
const story = (chatId, history) => ({
  chatId,
  card: { kind: 'world', name: 'Emberfall', description: 'A rain soaked river city of canals, guild towers and smugglers.', cast: null },
  members: [], player: { name: 'Rook', description: 'A wiry courier.' },
  codex: [{ id: 'c1', keywords: ['Mara'], description: 'Mara runs the Drowned Lantern tavern and secretly fences stolen guild seals.' }],
  profile: { pronouns: 'They/Them', tone: 'balanced', perspective: 'second', length: 'short' },
  history,
})
const invoke = (cmd, args) => run(`window.__TAURI_INTERNALS__.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(args)})`)
const narrate = (s) => run(`(async () => {
  const ch = new (await import('/node_modules/@tauri-apps/api/core.js')).Channel();
  let text = ''; ch.onmessage = (t) => { text += t };
  const t0 = performance.now();
  await window.__TAURI_INTERNALS__.invoke('ai_narrate', { story: ${JSON.stringify(s)}, job: crypto.randomUUID(), onText: ch });
  return { text, ms: Math.round(performance.now() - t0) };
})()`)

// 1. Resume the story from the first test after an app restart: its cache should come back from disk.
const h = [
  { id: 'm0', role: 'narrator', text: 'The rain hammers the canal docks as your boat bumps against the pier of the Drowned Lantern.' },
  { id: 'm1', role: 'player', text: 'I tie off the boat, step inside and ask for Mara.' },
]
let t0 = Date.now()
await invoke('ai_story_open', { chatId: 'e2e-test-story' })
console.log(`restore took ${Date.now() - t0} ms`)
let r = await narrate(story('e2e-test-story', h))
console.log(`resumed turn: ${r.ms} ms`)

// 2. A long story (~40K tokens of history): the window should cut to ~17K once, then stay put.
const filler = 'The lanterns along the canal flicker as barges slide past, their keepers trading gossip about guild politics, missing cargo and the price of salt. '
const long = []
for (let i = 0; i < 160; i++) long.push({ id: `L${i}`, role: i % 2 ? 'narrator' : 'player', text: `${i % 2 ? 'Narration' : 'I walk on'} ${i}. ${filler.repeat(i % 2 ? 9 : 2)}` })
long.push({ id: 'L160', role: 'player', text: 'I look for Mara in the crowd.' })
r = await narrate(story(process.argv[2] ?? 'e2e-long', long))
console.log(`long story first turn (window rebuild): ${r.ms} ms`)
long.push({ id: 'L161', role: 'narrator', text: r.text })
await invoke('ai_prewarm', { story: story(process.argv[2] ?? 'e2e-long', long) })
long.push({ id: 'L162', role: 'player', text: 'I wave at her.' })
r = await narrate(story(process.argv[2] ?? 'e2e-long', long))
console.log(`long story next turn: ${r.ms} ms\n${r.text.slice(0, 300)}`)
ws.close()
