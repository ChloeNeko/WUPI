// Generation speed with each sampler feature on and off. node engine/speed.mjs <port>
const port = process.argv[2]
const bans = JSON.parse((await import('node:fs')).readFileSync(process.argv[3], 'utf8'))
const prompt = '<bos><|turn>system\nYou are a fantasy narrator.<turn|>\n<|turn>user\nDescribe a long walk through a haunted forest.<turn|>\n<|turn>model\n<|channel>thought\n<channel|>'
const base = { prompt, n_predict: 300, temperature: 0.85, top_k: 64, top_p: 1, min_p: 0.1, id_slot: 2, cache_prompt: true, ignore_eos: true }
const variants = {
  plain: {},
  bans: { logit_bias: bans.map((i) => [i, false]) },
  dry: { dry_multiplier: 0.8, dry_base: 1.75, dry_allowed_length: 3, dry_penalty_last_n: 32768 },
  both: { logit_bias: bans.map((i) => [i, false]), dry_multiplier: 0.8, dry_base: 1.75, dry_allowed_length: 3, dry_penalty_last_n: 32768 },
  noTopK: { top_k: 0 },
}
for (const [name, v] of Object.entries(variants)) {
  const r = await fetch(`http://127.0.0.1:${port}/completion`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ ...base, ...v }) })
  const j = await r.json()
  console.log(name.padEnd(8), j.timings.predicted_per_second.toFixed(1), 't/s')
}
