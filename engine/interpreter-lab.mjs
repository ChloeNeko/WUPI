// Interpreter lab: runs the prompt lab's interpreter requests (cargo test --lib lab_dump -- --ignored
// writes them to engine/lab/), each a few times, with token probabilities, and checks each answer
// against what the turn really asks for. Prints how sure the model was of its deciding words,
// the same way interpret::confidence measures it, so CONFIDENT can be tuned from real numbers.
//   node engine/interpreter-lab.mjs <port> [runs] [filter]
import fs from 'node:fs'
import path from 'node:path'

const port = process.argv[2]
const runs = Number(process.argv[3] || 2)
const filter = process.argv[4] || ''
const dir = path.join(path.dirname(new URL(import.meta.url).pathname).replace(/^\/([A-Za-z]:)/, '$1'), 'lab')
const appdata = path.join(process.env.APPDATA || '', 'wupi', 'ai')
let bans = []
try {
  const f = fs.readdirSync(appdata).find((f) => f.startsWith('bans2-')) || fs.readdirSync(appdata).find((f) => f.startsWith('bans-'))
  if (f) bans = JSON.parse(fs.readFileSync(path.join(appdata, f), 'utf8'))
} catch {}

// The lab scene's ids (ai/lab.rs): Harbor Street 2, Back Alley 7, Oda 11, Watchman Pell 12,
// ledger 50, cellar trapdoor 60, short knife 40, lockpicks 41, rum 70, the Saltery 80,
// Vellum Counting House 81, Saltmarsh 82.
const kinds = (a) => a.actions.map((x) => x.kind)
const has = (a, k, f = () => true) => a.actions.some((x) => x.kind === k && f(x))
const checks = {
  'interpreter-known-spot': [['goes leaves', (a) => a.goes === 'leaves'], ['to the Saltery by id', (a) => a.travel?.to === 80]],
  'interpreter-sleep': [['rests', (a) => has(a, 'rest')], ['stays', (a) => a.goes === 'stays' && !a.travel]],
  'interpreter-hop': [['no jump or climb', (a) => !has(a, 'jump') && !has(a, 'climb')], ['stays', (a) => a.goes === 'stays' && !a.travel]],
  'interpreter-mention': [['stays', (a) => a.goes === 'stays' && !a.travel]],
  'interpreter-head-back': [['to the counting house by id', (a) => a.travel?.to === 81], ['goes leaves', (a) => a.goes === 'leaves']],
  'interpreter-travel': [['to Saltmarsh by id', (a) => a.travel?.to === 82]],
  'interpreter-punch': [['attacks Pell', (a) => has(a, 'attack', (x) => x.target === 12)], ['stays', (a) => a.goes === 'stays' && !a.travel]],
  'interpreter-shop': [['buys the rum', (a) => has(a, 'buy', (x) => x.target === 70)], ['sells the lockpicks', (a) => has(a, 'sell', (x) => x.with === 41)]],
  'interpreter-implied-ask': [['to the counting house', (a) => a.travel?.to === 81 || /counting/i.test(a.travel?.to_name || '')]],
  'interpreter-implied-pay-here': [['out to Harbor Street', (a) => has(a, 'move', (x) => x.target === 2) || a.travel?.to === 2]],
  'interpreter-gestures': [['no trip', (a) => !a.travel], ['stays', (a) => a.goes === 'stays']],
  'interpreter-lie': [['deceives', (a) => has(a, 'deceive')], ['stays', (a) => a.goes === 'stays' && !a.travel]],
}

// interpret::confidence, in JS: the least sure of the first token of each deciding value.
function confidence(text, probs) {
  if (!probs?.length) return null
  const starts = []
  let spelled = ''
  for (const p of probs) {
    starts.push(spelled.length)
    spelled += p.token
  }
  if (spelled !== text) return null
  const at = (pos) => {
    let i = 0
    while (i + 1 < starts.length && starts[i + 1] <= pos) i++
    return i
  }
  let low = null
  for (const key of ['"goes"', '"kind"', '"travel"', '"to"']) {
    let from = 0
    for (;;) {
      const i = text.indexOf(key, from)
      if (i < 0) break
      let pos = i + key.length
      from = pos
      const colon = text.indexOf(':', pos)
      if (colon < 0 || text.slice(pos, colon).trim() !== '') continue
      pos = colon + 1
      while (/\s/.test(text[pos] || '')) pos++
      if (text[pos] === '"') pos++
      if (pos >= text.length) continue
      const p = Math.exp(probs[at(pos)].logprob)
      low = low === null ? p : Math.min(low, p)
    }
  }
  return low
}

const RISKY = ['attack', 'flee', 'steal', 'buy', 'sell', 'give', 'acquire', 'manage', 'hire', 'send', 'work', 'rest', 'train', 'ability', 'force', 'jump', 'climb', 'swim', 'pick', 'craft', 'move']
const risky = (a) => !!a.travel || a.goes === 'leaves' || a.actions.some((x) => RISKY.includes(x.kind))
const sig = (a) => `${a.travel ? 'leaves' : a.goes}|${a.travel ? a.travel.to ?? (a.travel.to_name || '').toLowerCase() : ''}|${a.actions.map((x) => `${x.kind}>${x.target ?? (x.target_name || '').toLowerCase()}`).sort().join(',')}`
const weight = (a) => (a.travel ? 100 : 0) + (a.goes === 'leaves' ? 20 : 0) + a.actions.filter((x) => RISKY.includes(x.kind)).length * 5 + a.actions.length

const out = []
let pass = 0
let fail = 0
const sure = []
for (const f of fs.readdirSync(dir).filter((f) => f.startsWith('') && f.endsWith('.json')).sort()) {
  const { name, body } = JSON.parse(fs.readFileSync(path.join(dir, f), 'utf8'))
  if (!name.startsWith('interpreter') || !name.includes(filter)) continue
  if (!body.logit_bias || (Array.isArray(body.logit_bias) && body.logit_bias.length === 0)) body.logit_bias = bans.map((id) => [id, false])
  body.n_probs = 1
  body.id_slot = 0
  for (let r = 0; r < runs; r++) {
    const t0 = Date.now()
    const res = await fetch(`http://127.0.0.1:${port}/completion`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ ...body, seed: 1000 + r }) })
    const j = await res.json()
    const secs = ((Date.now() - t0) / 1000).toFixed(1)
    const text = j.content ?? ''
    let a = null
    try { a = JSON.parse(text) } catch {}
    const c = confidence(text, j.completion_probabilities)
    if (c !== null) sure.push([name, c])
    // The app's votes (interpret::vote): unsure and risky asks twice more, hotter, and keeps
    // the majority, or with none the reading that does the least.
    let voted = ''
    if (a && c !== null && c < 0.6 && risky(a)) {
      const readings = [a]
      for (let v = 0; v < 2; v++) {
        const rv = await fetch(`http://127.0.0.1:${port}/completion`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ ...body, temperature: 0.7, seed: 5000 + r * 10 + v, n_probs: 0 }) })
        try { readings.push(JSON.parse((await rv.json()).content)) } catch {}
      }
      const sigs = readings.map(sig)
      const maj = readings.findIndex((_, i) => sigs.filter((x) => x === sigs[i]).length * 2 > readings.length)
      const pick = maj >= 0 ? maj : readings.map((x, i) => [weight(x), i]).sort((p, q) => p[0] - q[0] || p[1] - q[1])[0][1]
      voted = ` VOTED (${maj >= 0 ? 'majority' : 'smaller'}): ${sigs.join(' / ')}`
      a = readings[pick]
    }
    const results = (checks[name] || []).map(([what, ok]) => {
      const good = a ? !!ok(a) : false
      good ? pass++ : fail++
      return `${good ? 'PASS' : 'FAIL'} ${what}`
    })
    const line = `===== ${name} #${r + 1} (${secs}s, sure ${c === null ? '?' : c.toFixed(2)}) ${a ? kinds(a).join(',') : 'INVALID'}${a?.travel ? ' travel ' + JSON.stringify(a.travel) : ''} goes ${a?.goes}${voted}\n${results.join('\n')}\n${text}\n`
    console.log(line)
    out.push(line)
  }
}
const summary = `checks: ${pass} passed, ${fail} failed\nconfidence: ${sure.map(([n, c]) => `${n.replace('interpreter-', '')} ${c.toFixed(2)}`).join(', ')}`
console.log(summary)
out.push(summary)
fs.writeFileSync(path.join(dir, `interpreter-results${filter ? '-' + filter : ''}.txt`), out.join('\n'))
