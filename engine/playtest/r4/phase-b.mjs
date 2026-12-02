// Round 4 Phase B: strong NPC (Maud Sandever) + minds + walk patterns (B4/B8/B9/B10) +
// hire + first flirting (ladder step 1-2). Labels B01.. node r4/phase-b.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT, devLines, sqlq, playerRow, whereIs, ledgerRows, sendText, waitIdle } from './h4.mjs'
import { q, money as moneyA, inv as invA, locs as locsA, clock as clockA, ledger as ledgerA } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-b.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }
const minds = () => q(CID, "SELECT m.entity_id, e.name, substr(m.personality,1,80) personality, m.trust, m.affection, m.fear FROM npc_minds m JOIN entities e ON e.id=m.entity_id ORDER BY m.entity_id")
const events = () => q(CID, 'SELECT * FROM events ORDER BY id DESC LIMIT 8')
await connect()

import { timedTurn } from './h4.mjs'
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, () => CID)
  mark(label)
  if (r.timedOut) { console.log('TIMEOUT at ' + label); process.exit(2) }
  if (r.fate?.length) return 'dead'
  return 'ok'
}

// where are we + minds baseline
await ck('B00-baseline', { where: whereIs(CID), clock: await clockA(CID), minds: await minds(), money: (await moneyA(CID)).slice(0, 3) })

// B01: find the wreck yard + Maud Sandever (Codex-named strong NPC)
await T('B01', "I walk down through the town to Strandlea beach and the salvagers' yard, and ask the first beach hand where I find Maud Sandever.")
await ck('B01-yard', { where: whereIs(CID), locs: await locsA(CID), npcsHere: await q(CID, "SELECT e.id, e.name, e.tier, e.hostile FROM entities e WHERE e.location_id=(SELECT location_id FROM entities WHERE kind='player')") })

// B02: introduce self to Maud
await T('B02', "I tell Maud Sandever straight out that I'm a tide diver looking for wreck work, that I've dived hulls in colder water than hers, and I ask what the yard pays for a day of it.")
await ck('B02-maud', { where: whereIs(CID), minds: await minds(), maudRow: await q(CID, "SELECT id, name, tier, location_id FROM entities WHERE name LIKE '%Sandever%' OR name LIKE '%Maud%'") })

// B03: earn a little trust: sign on for tomorrow's low tide
await T('B03', "I ask Maud if she'll take me on for tomorrow's low tide, and I offer to swim out and show her what I can bring up from the shallows today if she wants proof.")
await ck('B03-trust1', { minds: await minds() })

// B04: EARLY ADVANCE at low trust: must be refused/deflected in character (ladder step 2)
await T('B04', "I tell Maud she has the most striking grey eyes on this coast, and I ask her straight if she'd share a drink with me at the Half Tide tonight.")
await ck('B04-advance', { minds: await minds() })

// B05: walk hard pattern 1 (approach-verb at a place)
await T('B05', "I walk up to the Registry and ask the duty clerk what the doubled salvage duty on beach goods means for a diver working out of the yard.")
await ck('B05-registry', { where: whereIs(CID) })

// B06: walk hard pattern 2 (multi-leg: street then building)
await T('B06', "I walk to Cordage Street and up to the Salt Lantern baths, and pay Ilma for the common bath and a scrub.")
await ck('B06-baths', { where: whereIs(CID), money: (await moneyA(CID)).slice(0, 3), ledger: (await ledgerA(CID)).slice(-3), minds: await minds() })

// B07: place in other words: "the wreck yard" must not build a second place
await T('B07', "I go back to the wreck yard on the beach and look for Maud to hear her answer about the low tide.")
await ck('B07-othwords', { where: whereIs(CID), locs: await locsA(CID) })

// B08: hire with nobody named (B10 fix)
await T('B08', "While I wait I look around the yard for a beach hand willing to sign on for a silver a day to haul and sort.")
await ck('B08-hire', { party: await q(CID, 'SELECT * FROM party'), npcsHere: await q(CID, "SELECT e.id, e.name, e.tier FROM entities e WHERE e.location_id=(SELECT location_id FROM entities WHERE kind='player')") })

// B09: flirt with the eager one (Joli)
await T('B09', "On my way back along the quay I fall in with Joli, the Petrel's deckhand, and tease him about whether he kisses every girl who waves at his ship, or only the ones who can out swim him.")
await ck('B09-joli', { where: whereIs(CID), minds: await minds() })

// B10: flirt with the reserved one (Ilma) - second visit to the baths
await T('B10', "I go back to the Salt Lantern baths for the evening steam, and when Ilma brings the bucket I tell her the scrub was worth twice the price, and that her baths are the quietest place in this town.")
await ck('B10-ilma', { where: whereIs(CID), minds: await minds(), clock: await clockA(CID) })

// B11: the conditional one (Coraline) - ask the price of company
await T('B11', "I stop into the Amber Rose on Low Street and ask Coraline Mere, straight and polite, what an hour of her company costs.")
await ck('B11-coraline', { where: whereIs(CID), money: (await moneyA(CID)).slice(0, 3), ledger: (await ledgerA(CID)).slice(-3), minds: await minds() })

// B12: choices drawer (Director sanity, mid-story)
if (!done.has('B12')) {
  await tryClick(`document.querySelector('.chat-tab[aria-label="Choices"]')`, 'open choices drawer')
  let opts = null
  for (let i = 0; i < 60; i++) { opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`); if (opts && opts.length >= 3) break; await sleep(1500) }
  await shot('r4-pb-choices')
  await ck('B12-choices', { opts })
  if (opts && opts.length >= 2) {
    await clickOnce(`document.querySelectorAll('.chat-opt')[0]`, 'pick choice 1')
    let box = ''
    for (let i = 0; i < 90; i++) { box = await run(`document.querySelector('textarea[aria-label="Message"]')?.value ?? ''`); if (box && box.length >= 30) break; await sleep(1000) }
    await ck('B12-box', { boxLen: box.length, boxHead: box.slice(0, 140) })
    const before = await state()
    const want = before.ai + 1
    const t0 = Date.now()
    await clickOnce(`document.querySelector('.chat-send')`, 'SEND B12-choice')
    const r = await waitIdle(want, 330000)
    const reply = (await aiTexts()).slice(-1)[0] ?? ''
    await sleep(2500)
    const eng = devLines()
    log.push({ label: 'B12-choice', text: '[Director choice 1 unedited] ' + box.slice(0, 120), tDone: Math.round((Date.now() - t0) / 100) / 10, reply, engine: eng, loc: whereIs(CID), at: new Date().toISOString() })
    fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
    console.log('[B12-choice] sent unedited choice; interpreter line should be absent')
    mark('B12')
  }
}

// B13: redo R2/R3 reloads with fixed timers (mid-stream and late)
async function reloadAt(label, ms) {
  if (done.has(label)) return
  await waitIdle(0, 180000)
  const before = await state()
  const want = before.ai + 1
  const text = label === 'R2' ? "I ask Tammo at the Half Tide for a bowl of eel stew and a pot of small beer, and eat it watching the fog come up the street."
    : "I walk over to Fishcross market and ask the fishwife which stalls sell good oilskins."
  await sendText(text, label)
  await sleep(ms)
  const st = await state()
  const dots = st.busy
  log.push({ label: label + '-moment', at_ms: ms, dots, ai: st.ai, len: (st.lastAi || '').length })
  if (dots) {
    await run(`location.reload()`).catch(() => {})
    await sleep(6000)
    await connect()
    await sleep(2500)
    let result = null
    for (let i = 0; i < 200; i++) {
      const s = await state()
      if (!s.busy && s.ai >= want && (s.lastAi || '').length > 40) { result = { answered: true, after: (i * 2) + 's' }; break }
      if (s.err?.length) { result = { answered: false, error: s.err }; break }
      await sleep(2000)
    }
    if (!result) result = { answered: false, timedOut: true, st: await state() }
    await sleep(2500)
    const ai = devLines()
    log.push({ label: label + '-result', result, engine: ai.slice(-10) })
    fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
    console.log(label, 'reload result:', JSON.stringify(result))
    await shot('r4-pb-' + label.toLowerCase())
  } else {
    console.log(label, 'turn already done before reload moment; skip')
  }
  mark(label)
}
await reloadAt('R2', 7000)
await reloadAt('R3', 15000)

// B14: timeline + events audit
await ck('B14-events', { events: await events(), clock: await clockA(CID), scenario: await q(CID, "SELECT value FROM meta WHERE key='scenario'") })

console.log('PHASE B DONE')
process.exit(0)
