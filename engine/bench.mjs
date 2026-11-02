// Quick cache + speed bench against llama-server. node engine/bench.mjs
const url = 'http://127.0.0.1:8817/completion'
const para = 'The caravan moved slowly through the pass while the guards argued about the price of salt and the merchant counted his coins twice. '
const sys = '<bos><|turn>system\nYou are the narrator of a fantasy roleplay.\n' + para.repeat(Number(process.argv[2] ?? 400)) + '<turn|>\n'
let hist = ''
async function call(prompt, n = 60) {
  const r = await fetch(url, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ prompt, n_predict: n, temperature: 0.85, min_p: 0.1, top_p: 1, id_slot: 0, cache_prompt: true }) })
  const j = await r.json()
  const t = j.timings
  console.log(`cache_n=${t.cache_n} prompt_n=${t.prompt_n} pp=${t.prompt_per_second.toFixed(0)} t/s (${(t.prompt_ms/1000).toFixed(1)}s)  gen=${t.predicted_per_second.toFixed(1)} t/s`)
  return j.content
}
const turn = (u) => `<|turn>user\n${u}<turn|>\n<|turn>model\n<|channel>thought\n<channel|>`
for (let i = 0; i < 4; i++) {
  const p = sys + hist + turn(`I keep walking. (turn ${i})`)
  const out = await call(p)
  hist += turn(`I keep walking. (turn ${i})`) + out + '<turn|>\n'
}
console.log('reroll (same prompt as last turn):')
await call(sys + hist.slice(0, hist.lastIndexOf('<|turn>user')) + turn('I keep walking. (turn 3)'))
