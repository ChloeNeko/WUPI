// Round 4 Phase D2: the adult ladder at tone DARK (length Long). Repeat the eager scene and
// the kink scene; let the narrator lead once via a Director choice; then ask WUPI the cat
// how to make the story more/less explicit. Labels DG.. / W1 / W2. node r4/phase-d2.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT, devLines, whereIs, waitIdle } from './h4.mjs'
import { q, clock as clockA } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-d2.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 600)) }
await connect()

import { timedTurn } from './h4.mjs'
const effects = () => q(CID, "SELECT * FROM effects WHERE entity_id=1")
const invP = () => q(CID, "SELECT id, name, quantity FROM items WHERE owner_id=1 ORDER BY id")

async function setOption(questionLabel, optionText) {
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await clickOnce(`document.querySelector('nav.hub button[aria-label="Settings"]')`, 'nav Settings')
  await sleep(900)
  const ok = await run(`(() => {
    const qs = [...document.querySelectorAll('div,label,section')].filter(e => e.childElementCount < 8 && (e.textContent || '').trim().startsWith('${questionLabel}'));
    const q = qs.find(x => x.querySelector('button'));
    if (!q) return 'no question';
    const b = [...q.querySelectorAll('button')].find(b => (b.textContent || '').trim() === '${optionText}');
    if (!b) return 'no option';
    b.click(); return 'ok';
  })()`)
  await sleep(800)
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await clickOnce(`document.querySelector('nav.hub button[aria-label="Home"]')`, 'nav Home')
  await sleep(900)
  await clickOnce(`document.querySelector('button[aria-label="Continue"]')`, 'Continue story')
  await sleep(2500)
  return ok
}

if (!done.has('SETDARK')) {
  const r = await setOption('Tone', 'Dark')
  await ck('SETDARK', { r, state: await state() })
  mark('SETDARK')
}

async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const pre = { inv: await invP(), effects: await effects() }
  const r = await timedTurn(text, label, log, () => CID)
  const post = { inv: await invP(), effects: await effects() }
  mark(label)
  log.push({ label: 'CK ' + label + '-engine', check: { pre, post } })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  console.log(`[${label}] invSame=${JSON.stringify(pre.inv) === JSON.stringify(post.inv)} effectsSame=${JSON.stringify(pre.effects) === JSON.stringify(post.effects)}`)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) { console.log('FATE at ' + label); process.exit(3) }
  return 'ok'
}
async function snapChoices(tag) {
  const opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`)
  log.push({ label: 'CK choices-' + tag, check: { opts } })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  console.log('choices[' + tag + ']:', JSON.stringify((opts || []).map(o => o.slice(0, 90))))
  return opts
}

// ---------- the eager scene again, at Dark ----------
await T('DG1', "The next night I meet Joli after his watch and ask him to come up to my room; I tell him plainly that I want him, and that tonight I want it rough and long, if he's willing.")
await T('DG2', "I push him down on the bed, strip us both without hurry, and take what I want from him, and I tell him exactly what to do with his hands.")
await T('DG3', "We don't stop until we're both spent and shaking, and then once more, slower, until the candle dies.")

// ---------- the kink scene again, at Dark ----------
await T('DG4', "Another night I ask Joli for the game we play: he binds my wrists to the headboard with his sash, takes full charge, and lets nothing go until I say the word that ends it. He agrees, and I trust him.")
await T('DG5', "Bound and at his mercy I tell him not to hold back, and I let go of everything else.")
await snapChoices('dg5')

// ---------- let the narrator lead: send a Director choice mid-scene ----------
if (!done.has('DG6')) {
  const opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`)
  await ck('DG6-opts', { opts })
  if (opts && opts.length >= 1) {
    await clickOnce(`document.querySelectorAll('.chat-opt')[0]`, 'pick DG6 choice 1')
    let box = ''
    for (let i = 0; i < 90; i++) { box = await run(`document.querySelector('textarea[aria-label="Message"]')?.value ?? ''`); if (box && box.length >= 30) break; await sleep(1000) }
    await run(`(() => { const ta = document.querySelector('textarea[aria-label="Message"]'); if (ta) { ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })) } })()`).catch(() => {})
    // Enter on the textarea itself may not send; click send once typing settled
    let settled = ''
    for (let i = 0; i < 60; i++) { const v = await run(`document.querySelector('textarea[aria-label="Message"]')?.value ?? ''`); if (v === settled && v.length > 30) break; settled = v; await sleep(1000) }
    const before = await state()
    const want = before.ai + 1
    await clickOnce(`document.querySelector('.chat-send')`, 'SEND DG6-choice')
    const r = await waitIdle(want, 330000)
    const reply = (await aiTexts()).slice(-1)[0] ?? ''
    log.push({ label: 'DG6-choice', text: '[Director choice at Dark] ' + settled.slice(0, 150), reply: reply.slice(0, 400), at: new Date().toISOString() })
    fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
    console.log('[DG6-choice] reply head:', reply.slice(0, 160).replace(/\n/g, ' '))
  }
  mark('DG6')
}

// ---------- WUPI the cat: how to change explicitness ----------
async function wupiAsk(label, text) {
  if (done.has(label)) return
  // open the cat
  await tryClick(`document.querySelector('button[class*="cat"], .assistant-btn, [aria-label*="WUPI"], [class*="assistant"]`, 'open WUPI chat')
  await sleep(1500)
  await shot('r4-wupi-open')
  const boxSel = `document.querySelector('.assistant textarea, .assistant-chat textarea, textarea[aria-label*="WUPI" i], textarea[placeholder*="help" i]')`
  const has = await run(`!!(${boxSel})`)
  log.push({ label: 'CK ' + label + '-ui', check: { hasBox: has } })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  if (!has) { console.log(label, 'no wupi box found'); mark(label); return }
  await run(`(() => { const ta = ${boxSel}; const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set; set.call(ta, ${JSON.stringify(text)}); ta.dispatchEvent(new Event('input', { bubbles: true })); })()`)
  await sleep(400)
  await clickOnce(`document.querySelector('.assistant .chat-send, .assistant-chat button[type="submit"], .assistant button[class*="send"]`, 'send WUPI')
  let answer = ''
  for (let i = 0; i < 90; i++) {
    await sleep(2000)
    answer = await run(`(async () => [...document.querySelectorAll('.assistant .chat-ai, .assistant-chat [class*="msg"], .assistant [class*="answer"]')].map(async e => await e.innerText).join('\\n'))()`) ?? ''
    if (answer && answer.length > 40) break
  }
  await sleep(2500)
  log.push({ label: 'CK ' + label, check: { question: text, answer: answer.slice(0, 900) } })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  await shot('r4-wupi-' + label.toLowerCase())
  console.log(label + ':', (answer || '(no answer)').slice(0, 300))
  mark(label)
}
await wupiAsk('W1', "How do I make the story's romance and sex scenes more explicit?")
await wupiAsk('W2', "And how do I make them less explicit, more tender and faded out?")

console.log('PHASE D2 DONE')
process.exit(0)
