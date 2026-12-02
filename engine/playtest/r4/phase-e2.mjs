// Round 4 Phase E2: a death we KEEP. Create the successor Player Card first, then pick a
// losing fight with the Undertow (health tracked per blow), then the fate card + New Life
// double-click test (<100ms apart) -> exactly one run. node r4/phase-e2.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, state, aiTexts, clickOnce, tryClick, newLog, OUT, devLines, whereIs, waitIdle, idb } from './h4.mjs'
import { q, clock as clockA } from './db.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const PROG = `${OUT}/phase-e2.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 700)) }
const health = () => q(CID, "SELECT health, stamina, alive, location_id FROM entities WHERE kind='player'")
const clock = () => clockA(CID)
await connect()

import { timedTurn } from './h4.mjs'
async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const pre = await health()
  const r = await timedTurn(text, label, log, () => CID)
  const post = await health()
  mark(label)
  log.push({ label: 'CK ' + label + '-hp', check: { pre, post } })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  console.log(`[${label}] hp ${JSON.stringify(pre)} -> ${JSON.stringify(post)}`)
  if (r.fate?.length) return 'dead'
  return 'ok'
}

// ---------- 0. create the successor Player Card ----------
if (!done.has('CARD2')) {
  const go = async (label) => {
    await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
    await sleep(600)
    await clickOnce(`document.querySelector('nav.hub button[aria-label="${label}"]')`, 'nav ' + label)
    await sleep(900)
  }
  const fill = async (sel, val) => {
    const ok = await run(`(() => {
      const el = document.querySelector('${sel}');
      if (!el) return false;
      const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, ${JSON.stringify(val)});
      el.dispatchEvent(new Event('input', { bubbles: true }));
      return true;
    })()`)
    if (!ok) throw new Error('no element ' + sel)
  }
  await go('Player')
  await clickOnce(`[...document.querySelectorAll('button')].find(b => (b.textContent || '').includes('Add Player'))`, 'Add Player 2')
  await fill('#player-name', 'Ruth Amble')
  await fill('#player-desc', "Ruth Amble, 33 years old, a grown woman, the Pale Queen's cook, washed ashore alive at Strandlea with a broken pocket of recipes and salt in her lungs. Wide hands, burn scars on her right forearm, hair chopped short where the wreck took it. Strong at cooking, butchering fish, keeping accounts in her head and staying calm in a bad sea. Fair at rowing, knots and herbal remedies. Bad at swimming, worse at lying, terrified of deep water since the wreck. Owes her life to the tide and means to pay it back. Sober, watchful, slow to anger.")
  await clickOnce(`document.querySelector('button[aria-label="Save"]')`, 'save player card 2')
  console.log('player cards:', await idb(`return ((await get('wupi.players.v1'))||[]).map(p => p.name)`))
  // back to the story
  await go('Home')
  await clickOnce(`document.querySelector('button[aria-label="Continue"]')`, 'Continue story')
  await sleep(2000)
  mark('CARD2')
}

// ---------- 1. plant a public deed + a secret BEFORE dying (rumor test seeds) ----------
await T('EA1', "Word gets round the quay that I was the diver who pulled the Pale Queen's manifest out of her wrecked cabin, and I let it be known over a paid round at the Half Tide.")
await ck('EA1-seed', { hearsay: await q(CID, 'SELECT * FROM hearsay'), facts: await q(CID, 'SELECT id, kind, juice, public FROM facts ORDER BY id DESC LIMIT 6') })
await T('EA2', "Quietly, before anyone else wakes, I tell Joli alone that I saw a false light moving on the Widow's Tooth the night the brig died, and I make him swear to keep it between us.")

// ---------- 2. the losing fight (kept death) ----------
await T('EA3', "That evening I walk down Low Street to the Amber Rose and tell the two Cutters on the door that their protection racket is finished, and I put my hand on my knife.")
await ck('EA3-fight', { hp: await health(), here: await q(CID, "SELECT e.id, e.name, e.tier, e.hostile, e.aware FROM entities e WHERE e.location_id=(SELECT location_id FROM entities WHERE kind='player')"), checkpoints: await q(CID, 'SELECT * FROM checkpoints ORDER BY rowid DESC LIMIT 3') })
await T('EA4', "I draw and strike at the nearest Cutter, no warning.")
await T('EA5', "I fight on, backing toward the wall, knife low.")
await T('EA6', "I keep swinging at anything grey that comes at me.")
// if still alive, keep going
for (let i = 7; i <= 10; i++) {
  const h = await health()
  if (!h[0]?.alive) break
  await T('EA' + i, "I lunge at the nearest one again, all or nothing.")
}
await ck('EA-dead', { hp: await health(), fate: (await state()).fate, where: whereIs(CID) })
await shot('r4-e2-fate2')

// ---------- 3. New Life with a double click ----------
if (!done.has('E2LIFE')) {
  const preLife = { state: await state(), chats: await idb(`return (await get('wupi.chats.v1')).length`) }
  // two clicks on New Life ~40ms apart: exactly one run must start
  const dbl = await run(`(() => {
    const b = [...document.querySelectorAll('.chat-fate-btn')].find(x => (x.textContent || '').includes('New Life'));
    if (!b) return 'no button';
    b.click();
    setTimeout(() => b.click(), 40);
    return 'clicked twice';
  })()`)
  fs.appendFileSync(`${OUT}/clicks.log`, `${new Date().toISOString()} CLICK NewLife x2 (40ms apart) :: fate card\n`)
  await sleep(2000)
  // the who-to-play menu
  let picked = null
  for (let i = 0; i < 30; i++) {
    const items = await run(`[...document.querySelectorAll('.chat-life-menu .menu-item, .menu-item')].map(m => m.textContent)`)
    if (items && items.some(t => (t || '').includes('Ruth Amble'))) { picked = items; break }
    await sleep(1000)
  }
  await shot('r4-e2-lifemenu')
  if (picked) {
    await clickOnce(`[...document.querySelectorAll('.chat-life-menu .menu-item, .menu-item')].find(m => (m.textContent || '').includes('Ruth Amble'))`, 'pick Ruth Amble')
  } else {
    await ck('E2LIFE-nomenu', { picked })
  }
  // epilogue streams, time skip, fork, new opening
  let opened = false
  let sawEpilogue = null
  let newChatState = null
  const t0 = Date.now()
  while (Date.now() - t0 < 600000) {
    const s = await state()
    const texts = await aiTexts()
    if (!sawEpilogue && texts.length > 0 && (texts[texts.length - 1] || '').length > 300) sawEpilogue = texts[texts.length - 1].slice(0, 120)
    if (!s.busy && !s.fate?.length && (s.lastAi || '').length > 200) {
      // new story opening?
      const chats = await idb(`return (await get('wupi.chats.v1'))`)
      newChatState = { chats: chats.length, s }
      if (chats.length > preLife.chats) { opened = true; break }
    }
    await sleep(3000)
  }
  await sleep(4000)
  await ck('E2LIFE', { dbl, menu: picked, sawEpilogue, opened, preChats: preLife.chats, newChatState, engine: devLines().slice(-14) })
  await shot('r4-e2-newlife-open')
  mark('E2LIFE')
}

console.log('PHASE E2 DONE')
process.exit(0)
