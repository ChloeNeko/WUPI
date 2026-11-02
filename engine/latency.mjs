// Per-turn latency budget: prompt processing and generation speed at the sizes WUPI's jobs use.
// Start a standalone server with the app's flags first, then: node engine/latency.mjs <port>
const port = process.argv[2]
const url = `http://127.0.0.1:${port}/completion`
const filler = 'The caravan rolled through the valley while the guards argued about the weather and the price of salt. '
const wrap = (sys, user) => `<bos><|turn>system\n${sys}<turn|>\n<|turn>user\n${user}<turn|>\n<|turn>model\n<|channel>thought\n<channel|>`
async function run(label, prompt, n, slot, extra = {}) {
  const r = await fetch(url, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ prompt, n_predict: n, id_slot: slot, cache_prompt: true, temperature: 0.2, ignore_eos: true, ...extra }) })
  const j = await r.json()
  const t = j.timings
  console.log(`${label.padEnd(34)} prompt ${String(t.prompt_n).padStart(6)} tok @ ${t.prompt_per_second.toFixed(0).padStart(5)} t/s = ${(t.prompt_ms / 1000).toFixed(2)}s | gen ${String(t.predicted_n).padStart(4)} tok @ ${t.predicted_per_second.toFixed(1)} t/s = ${(t.predicted_ms / 1000).toFixed(2)}s`)
}
const big = filler.repeat(800) // ~17K tokens
const small = filler.repeat(60) // ~1.3K tokens
await run('warmup', wrap('x', 'hi'), 8, 3)
await run('narrator cold 17K, 350 out', wrap('You are a narrator.', big), 350, 0)
await run('narrator cached +30 tok, 350 out', wrap('You are a narrator.', big + ' The player draws a sword.'), 350, 0)
await run('interpreter 1.3K cold, 120 out', wrap('Return JSON.', small), 120, 1)
await run('interpreter cached prefix, 120 out', wrap('Return JSON.', small + ' I attack the guard.'), 120, 1)
await run('tracker 3K cold, 150 out', wrap('Return JSON.', filler.repeat(140)), 150, 2)
const schema = { type: 'object', properties: { actions: { type: 'array', items: { type: 'object', properties: { verb: { type: 'string' }, target: { type: 'string' } }, required: ['verb', 'target'] } } }, required: ['actions'] }
await run('interpreter + json_schema, 120 out', wrap('Return JSON.', small + ' I attack the guard again.'), 120, 1, { json_schema: schema, ignore_eos: false })
