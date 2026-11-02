// Evaluate one expression in the running app's webview. node engine/cdp.mjs "<expr>"
const targets = await (await fetch('http://127.0.0.1:9222/json')).json()
const ws = new WebSocket(targets.find((t) => t.type === 'page').webSocketDebuggerUrl)
await new Promise((r) => ws.addEventListener('open', r, { once: true }))
ws.send(JSON.stringify({ id: 1, method: 'Runtime.evaluate', params: { expression: process.argv[2], awaitPromise: true, returnByValue: true } }))
const m = await new Promise((r) => ws.addEventListener('message', (e) => r(JSON.parse(e.data))))
console.log(JSON.stringify(m.result?.result?.value ?? m.result))
ws.close()
