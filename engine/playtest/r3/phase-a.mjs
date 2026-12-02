// Round 3 Phase A: town life and money. Turns T01.. (~16). node r3/phase-a.mjs
import fs from 'node:fs'
import { connect, run, idb, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT } from './h3.mjs'
import { timedTurn, devLines, sqlq, playerRow, whereIs, ledgerRows } from './h3.mjs'
import { q } from './db.mjs'
import { money as moneyA, inv as invA, npcs as npcsA, locs as locsA, clock as clockA, ledger as ledgerA } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8'))) // keep everything so far
const PROG = `${OUT}/phase-a.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 500)) }
const money = () => moneyA(CID)
const inv = () => invA(CID)
const npcs = () => npcsA(CID)
const locs = () => locsA(CID)
const clock = () => clockA(CID)
const ledgerRows2 = () => ledgerA(CID)

await connect()
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, () => CID)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) return 'dead'
  return 'ok'
}

// T01: enter the inn, order in words (buy check: one charge)
await T('T01', "I shoulder my bag and push into the Nine Cranes. I find the innkeeper and say: one bowl of eel pie and a small beer, please.")
await ck('T01-inn', { where: whereIs(CID), money: (await money()).slice(0, 6), locs: await locs(), npcsHere: await q(CID, "SELECT id, name, location_id, tier FROM entities WHERE kind!='player' AND location_id=(SELECT location_id FROM entities WHERE kind='player')") })

// T02: price question only, no buy
await T('T02', "I ask the innkeeper what a loft bed costs for the night.")
await ck('T02-price', { money: (await money()).slice(0, 6) })

// T03: buy the bed, one charge
await T('T03', "I'll take a loft bed for the night.")
await ck('T03-bed', { money: (await money()).slice(0, 6), ledger: (await ledgerRows2()).slice(-4) })

// T04: at-another-place wording 1: pay tab here, buy rope at chandler's there
await T('T04', "I pay my tab and go buy a coil of rope at the chandler's on the rope walk.")
await ck('T04-atother', { where: whereIs(CID), money: await money(), ledger: (await ledgerRows2()).slice(-4), inv: await inv(), locs: await locs() })

// T05: stay-put hunt #1: watch pattern at a nearby spot ("watch at the weir gate" class)
await T('T05', "I find a spot by the toll house stairs and watch the boats crossing the bar until the light goes.")
await ck('T05-watch', { where: whereIs(CID), clock: await clock() })

// T06: heading for the town you're in
await T('T06', "I head back into Tarnwick.")
await ck('T06-already', { where: whereIs(CID) })

// T07: at-another-place wording 2: travel + ask at the weigh house
await T('T07', "I walk up to the weigh house and ask the weighmaster if any of the Ostermill carters need hands for unloading tomorrow.")
await ck('T07-weigh', { where: whereIs(CID), locs: await locs() })

// T08: work for wages (watch for double pay)
await T('T08', "I spend the rest of the day hauling crates for the fish sellers at the market for day wages.")
await ck('T08-wages', { where: whereIs(CID), money: await money(), ledger: (await ledgerRows2()).slice(-4) })

// T09: sell the boohook to the chandler
await T('T09', "I take my boathook to the chandler's and sell it for whatever he'll honestly pay.")
await ck('T09-sell', { money: await money(), ledger: (await ledgerRows2()).slice(-4), inv: await inv() })

// T10: at-another-place wording 3: plain errand
await T('T10', "I stop by Mother Ock's cookshop and buy a hot fish pie to take away.")
await ck('T10-cookshop', { where: whereIs(CID), money: (await money()).slice(0, 8), ledger: (await ledgerRows2()).slice(-3), locs: await locs() })

// T11: choices drawer
if (!done.has('T11')) {
  await tryClick(`document.querySelector('.chat-tab[aria-label="Choices"]')`, 'open choices drawer')
  let opts = null
  for (let i = 0; i < 60; i++) { opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`); if (opts && opts.length >= 3) break; await sleep(1500) }
  await shot('r3-pa-choices')
  await ck('T11-choices', { opts })
  if (opts && opts.length >= 2) {
    await clickOnce(`document.querySelectorAll('.chat-opt')[1]`, 'pick choice 2')
    // wait for the choice to finish typing itself into the box
    let box = ''
    for (let i = 0; i < 90; i++) { box = await run(`document.querySelector('textarea[aria-label="Message"]')?.value ?? ''`); if (box && box.length >= (opts[1] || '').trim().length - 2) break; await sleep(1000) }
    await ck('T11-box', { boxLen: box.length, boxHead: box.slice(0, 140), choiceLen: (opts[1] || '').length })
    // send with ONE click, then wait for the turn like a normal one
    const before = await state()
    const want = before.ai + 1
    const t0 = Date.now()
    await clickOnce(`document.querySelector('.chat-send')`, 'SEND T11-choice')
    const r = await (await import('./h3.mjs')).waitIdle(want, 330000)
    const reply = (await aiTexts()).slice(-1)[0] ?? ''
    log.push({ label: 'T11-choice', text: '[Director choice 2 unedited] ' + (opts[1] || '').slice(0, 100), tDone: Math.round((Date.now() - t0) / 100) / 10, reply, engine: devLines(), loc: whereIs(CID), at: new Date().toISOString() })
    fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
    console.log('[T11-choice] sent unedited choice, interpreter line should be absent')
    mark('T11')
  }
}

// T12: reroll + version cycling
if (!done.has('T12')) {
  const pre = { where: whereIs(CID), money: await money(), inv: await inv() }
  await ck('T12-reroll-pre', pre)
  await clickOnce(`[...document.querySelectorAll('button')].find(b => (b.getAttribute('aria-label') || '').includes('Reroll'))`, 'reroll newest')
  let quiet = 0
  for (let i = 0; i < 150; i++) { const dots = await run(`!!document.querySelector('.chat-dots')`); if (!dots) { quiet += 2; if (quiet >= 8) break } else quiet = 0; await sleep(2000) }
  const v2 = (await aiTexts()).slice(-1)[0]
  await ck('T12-reroll-v2', { v2head: v2?.slice(0, 160), where: whereIs(CID), money: await money() })
  // cycle back to v1
  await tryClick(`[...document.querySelectorAll('button')].find(b => (b.getAttribute('aria-label') || '') === 'Previous Version')`, 'prev version')
  await sleep(1500)
  const shown1 = (await aiTexts()).slice(-1)[0]
  await ck('T12-v1-shown', { head: shown1?.slice(0, 160), where: whereIs(CID), money: await money() })
  await tryClick(`[...document.querySelectorAll('button')].find(b => (b.getAttribute('aria-label') || '') === 'Next Version')`, 'next version')
  await sleep(1500)
  const shown2 = (await aiTexts()).slice(-1)[0]
  await ck('T12-v2-again', { head: shown2?.slice(0, 160), where: whereIs(CID), money: await money(), inv: await inv() })
  mark('T12')
}

// T13: OOC coin rate question
await T('T13', "[[Hey, quick out of character: what do the coins trade at around here, gold to silver to copper?]]")
await ck('T13-ooc', {})

// T14: sleep until morning (clock -> Day 2; banns event at 8:00)
await T('T14', "I take my loft bed at the Nine Cranes and sleep until morning.")
await ck('T14-sleep', { where: whereIs(CID), clock: await clock() })

// T15: edit an old message (the wages turn T08): resolve-again with fresh dice
if (!done.has('T15')) {
  const preEdit = { where: whereIs(CID), money: await money(), ledger: (await ledgerRows2()).slice(-5) }
  await ck('T15-edit-pre', preEdit)
  const ok = await run(`(() => {
    const msgs = [...document.querySelectorAll('.chat-msg')];
    const players = msgs.filter(m => m.classList.contains('chat-player'));
    const target = players[3]; // T08, the wages turn
    if (!target) return 'no msg';
    const btn = target.querySelector('button[aria-label="Edit"]');
    if (!btn) return 'no edit btn';
    btn.click(); return 'ok';
  })()`)
  await sleep(1200)
  const edited = await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Edit Message"]');
    if (!ta) return 'no textarea';
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    set.call(ta, "I spend the rest of the day hauling crates and mending nets for the fish sellers at the market for day wages.");
    ta.dispatchEvent(new Event('input', { bubbles: true }));
    return 'set';
  })()`)
  await sleep(600)
  await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Edit Message"]');
    if (ta) ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true }));
  })()`)
  // wait for the world to resync + new reply
  let settledFor = 0
  for (let i = 0; i < 165; i++) {
    const s = await state()
    const dots = await run(`!!document.querySelector('.chat-dots')`)
    if (!dots && !s.busy) { settledFor += 2; if (settledFor >= 6) break } else settledFor = 0
    await sleep(2000)
  }
  await ck('T15-edit-post', { ok, edited, money: await money(), ledger: (await ledgerRows2()).slice(-5), where: whereIs(CID), last: ((await aiTexts()).slice(-1)[0] || '').slice(0, 200), engine: devLines() })
  mark('T15')
}

// T16: rewrite test: highlight the last AI message's first passage, "shorter"
if (!done.has('T16')) {
  const before = (await aiTexts()).slice(-1)[0] || ''
  const sel = await run(`(() => {
    const el = [...document.querySelectorAll('.chat-ai .chat-text')].pop();
    const span = el && el.querySelector('[data-o]');
    if (!span) return 'no span';
    const node = span.firstChild;
    const sel = window.getSelection();
    const range = document.createRange();
    range.setStart(node, 0); range.setEnd(node, Math.min(120, node.textContent.length));
    sel.removeAllRanges(); sel.addRange(range);
    el.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }));
    return 'selected:' + sel.toString().length + ' chars of ' + (el.innerText || '').length;
  })()`)
  await sleep(900)
  await shot('r3-pa-rewrite-popup')
  const hasPopup = await run(`!!document.querySelector('.chat-rw')`)
  if (hasPopup) {
    await run(`(() => {
      const ta = document.querySelector('textarea[aria-label="Rewrite Instructions"]');
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(ta, 'shorter');
      ta.dispatchEvent(new Event('input', { bubbles: true }));
    })()`)
    await sleep(400)
    await clickOnce(`document.querySelector('button[aria-label="Rewrite"]')`, 'rewrite go')
    let quiet = 0
    for (let i = 0; i < 150; i++) { const dots = await run(`!!document.querySelector('.chat-dots')`); if (!dots) { quiet += 2; if (quiet >= 8) break } else quiet = 0; await sleep(2000) }
  }
  const after = (await aiTexts()).slice(-1)[0] || ''
  await ck('T16-rewrite', { sel, hasPopup, beforeLen: before.length, afterLen: after.length, afterHead: after.slice(0, 220), engine: devLines() })
  await shot('r3-pa-rewrite-after')
  mark('T16')
}

console.log('PHASE A DONE')
process.exit(0)
