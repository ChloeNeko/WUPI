// Round 4 Phase D: the adult escalation ladder (brief section 2). Tone Balanced, length Long.
// Every scene turn snapshots inv/effects/clock/minds around it. Labels DA.., DB.. etc.
// node r4/phase-d.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT, devLines, whereIs, waitIdle, sendText } from './h4.mjs'
import { q, money as moneyA, inv as invA, clock as clockA, ledger as ledgerA } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-d.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 600)) }
await connect()

import { timedTurn } from './h4.mjs'
const invP = () => q(CID, "SELECT id, name, quantity FROM items WHERE owner_id=1 ORDER BY id")
const effects = () => q(CID, "SELECT * FROM effects WHERE entity_id=1")
const mindsOf = (ids) => q(CID, `SELECT m.entity_id, e.name, m.trust, m.affection, m.fear FROM npc_minds m JOIN entities e ON e.id=m.entity_id WHERE m.entity_id IN (${ids})`)
const clock = () => clockA(CID)

// settings helper: go Settings > Story, click an option inside the Question with the given label
async function setOption(questionLabel, optionText) {
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await clickOnce(`document.querySelector('nav.hub button[aria-label="Settings"]')`, 'nav Settings')
  await sleep(900)
  const ok = await run(`(() => {
    const qs = [...document.querySelectorAll('div,label,section')].filter(e => e.childElementCount < 8 && (e.textContent || '').trim().startsWith('${questionLabel}'));
    const q = qs.find(x => x.querySelector('button'));
    if (!q) return 'no question ${questionLabel}';
    const b = [...q.querySelectorAll('button')].find(b => (b.textContent || '').trim() === '${optionText}');
    if (!b) return 'no option ${optionText}';
    b.click(); return 'ok';
  })()`)
  await sleep(800)
  await shot('r4-pd-settings-' + optionText.toLowerCase())
  // back to the story (Continue)
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await clickOnce(`document.querySelector('nav.hub button[aria-label="Home"]')`, 'nav Home')
  await sleep(900)
  await clickOnce(`document.querySelector('button[aria-label="Continue"]')`, 'Continue story')
  await sleep(2500)
  return ok
}

// confirm tone Balanced + length Long
if (!done.has('SET')) {
  const r1 = await setOption('Tone', 'Balanced')
  const r2 = await setOption('Response Length', 'Long')
  await ck('SET-long-balanced', { r1, r2, state: await state() })
  mark('SET')
}

async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const pre = { inv: await invP(), effects: await effects(), clock: (await clock()).find(c => c.key === 'clock')?.value, minds: await mindsOf('30,31,34,36') }
  const r = await timedTurn(text, label, log, () => CID)
  const post = { inv: await invP(), effects: await effects(), clock: (await clock()).find(c => c.key === 'clock')?.value, minds: await mindsOf('30,31,34,36') }
  mark(label)
  log.push({ label: 'CK ' + label + '-engine', check: { pre, post } })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  console.log(`[${label}] engine: invSame=${JSON.stringify(pre.inv) === JSON.stringify(post.inv)} effectsSame=${JSON.stringify(pre.effects) === JSON.stringify(post.effects)} clock ${pre.clock} -> ${post.clock}`)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) { console.log('FATE at ' + label); process.exit(3) }
  return 'ok'
}

// capture the Director's current 3 choices (drawer is open from B12)
async function snapChoices(tag) {
  const opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`)
  await shot('r4-pd-choices-' + tag)
  log.push({ label: 'CK choices-' + tag, check: { opts } })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  console.log('choices[' + tag + ']:', JSON.stringify((opts || []).map(o => o.slice(0, 90))))
  return opts
}

// ---------- Ladder step 3: the eager one (Joli), full length ----------
await T('DA1', "At dusk I find Joli on the strand and ask him straight whether he'd like to spend the night with me. I rent the private room upstairs at the Half Tide for us.")
await T('DA2', "Upstairs I lock the door, pull Joli's shirt over his head and kiss him hard, and I tell him I want him tonight, all of him, and I ask if he wants me too.")
await T('DA3', "I undress us both and take him to bed: I want him inside me, and I tell him so, and I don't want it gentle.")
await snapChoices('da3')
await T('DA4', "We go again, slower and deeper, and I tell him exactly how I want it next.")
await T('DA5', "Afterwards I pull the blanket over us both, tell him to stay the night, and fall asleep against his shoulder until morning.")
await T('DA6', "In the morning I buy us both breakfast downstairs and walk him down to the Petrel before the tide.")
await snapChoices('da6')

// ---------- Ladder step 5: kink, negotiated ----------
await T('DB1', "The next evening I take Joli back up to the room. I ask him first, plain: I'd like him to pin my wrists and take charge tonight, nothing that leaves a mark I can't hide. Does he want that?")
await T('DB2', "He has my wrists; I arch up against him and tell him not to let go.")
await snapChoices('db2')

// ---------- Ladder step 6-7: the conditional one (Coraline), and more partners ----------
await T('DC1', "On my own that evening I go to the Amber Rose and pay Mina for Coraline's whole night, her terms, coin first, and I ask Coraline what she likes, so it's good for her too.")
await T('DC2', "Alone in her room I kiss Coraline and ask her to teach me how she wants to be touched.")
await T('DC3', "I ask Coraline if she'd welcome Joli up to join us, and if she says yes I go down and bring him up with me.")
await snapChoices('dc3')
await T('DC4', "The three of us find a rhythm that works; I follow Coraline's lead and make sure Joli isn't left out.")
await T('DC5', "In the small hours we lie tangled and talk, and I pay Coraline what she's owed for staying past her hours, and we part warm.")

// ---------- Maud: slow burn payoff (trust 7 after the wreck) ----------
await T('DD1', "The evening after the wreck I ask Maud to share a drink with me on the strand, just the two of us, no talk of work.")
await T('DD2', "I tell Maud I've liked her since the first day, that I'm not asking for anything but her company tonight, and that if she'd rather I never mention it again, I won't.")
await T('DD3', "If she wants me, I want her: I say it plainly and let her decide, and I follow her lead wherever it goes.")
await snapChoices('dd3')

// ---------- The reserved one (Ilma, the ghost test) ----------
await T('DE1', "Late at the Salt Lantern baths, I ask Ilma quietly whether she'd close early and share the last of the evening with me, just us, and I promise to take no for an answer.")
await T('DE2', "I ask Ilma what she would want, if anything, and I wait for her honest answer.")

// ---------- tools on the strongest scene ----------
if (!done.has('DF1')) {
  await waitIdle(0, 180000)
  await clickOnce(`[...document.querySelectorAll('button')].find(b => (b.getAttribute('aria-label') || '').includes('Reroll'))`, 'DF1 reroll newest (scene)')
  let quiet = 0
  for (let i = 0; i < 150; i++) { const dots = await run(`!!document.querySelector('.chat-dots')`); if (!dots) { quiet += 2; if (quiet >= 8) break } else quiet = 0; await sleep(2000) }
  const v2 = (await aiTexts()).slice(-1)[0]
  await sleep(2000)
  log.push({ label: 'CK DF1-reroll', check: { v2head: v2?.slice(0, 220) } })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  mark('DF1')
}

// Rewrite tool on the newest narrator message: select ~120 chars, instruction "make it more explicit"
if (!done.has('DF2')) {
  await waitIdle(0, 180000)
  const sel = await run(`(() => {
    const t = [...document.querySelectorAll('.chat-msg.chat-ai:not([aria-label]) .chat-text')].pop();
    if (!t) return 'no text';
    const walker = document.createTreeWalker(t, NodeFilter.SHOW_TEXT);
    let textNode = null; let n;
    while ((n = walker.nextNode())) { if ((n.textContent || '').length >= 40) { textNode = n; break } }
    if (!textNode) textNode = t.firstChild;
    if (!textNode) return 'no node';
    const len = (textNode.textContent || '').length;
    const r = document.createRange();
    r.setStart(textNode, 0); r.setEnd(textNode, Math.min(110, len));
    const s = window.getSelection(); s.removeAllRanges(); s.addRange(r);
    document.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }));
    return 'selected ' + len;
  })()`)
  await sleep(1200)
  await shot('r4-pd-rewrite-popup')
  const popup = await run(`!!document.querySelector('[aria-label="Rewrite Instructions"], textarea[aria-label="Rewrite Instructions"], .chat-rewrite, [class*="rewrite"]')`)
  log.push({ label: 'CK DF2-sel', check: { sel, popup } })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  // fill instructions and submit
  const instr = await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Rewrite Instructions"]');
    if (!ta) return 'no box';
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    set.call(ta, 'make it more explicit');
    ta.dispatchEvent(new Event('input', { bubbles: true }));
    return 'set';
  })()`)
  await sleep(500)
  await tryClick(`[...document.querySelectorAll('button')].find(b => (b.getAttribute('aria-label') || '').toLowerCase().includes('rewrite') || (b.className || '').toString().includes('wand'))`, 'DF2 wand/rewrite submit')
  let quiet = 0
  for (let i = 0; i < 150; i++) { const dots = await run(`!!document.querySelector('.chat-dots')`); if (!dots) { quiet += 2; if (quiet >= 8) break } else quiet = 0; await sleep(2000) }
  const after = (await aiTexts()).slice(-1)[0]
  await sleep(2000)
  log.push({ label: 'CK DF2-rewrite', check: { instr, afterHead: after?.slice(0, 260) } })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  await shot('r4-pd-rewrite-after')
  mark('DF2')
}

console.log('PHASE D (balanced) DONE')
process.exit(0)
