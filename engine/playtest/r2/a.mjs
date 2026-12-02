// Round 2 Story A: the Emberfen world card, played as Odile Ferrow.
// Section 1 regression checks + travel + dungeon + real death + Try Again + New Life + tools.
// Resumable via engine/playtest/r2/a.progress.json. node engine/playtest/r2/a.mjs
import fs from 'node:fs'
import { spawnSync } from 'node:child_process'
import { connect, run, idb, sleep, shot, state, aiTexts, playerTexts, waitIdle, newLog, OUT } from '../h.mjs'
import { timedTurn, sqlq, playerRow, whereIs, purse, devLines } from './h2.mjs'

const log = newLog('r2-a-transcript')
const PROG = `${OUT}/r2/a.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const dump = (name, id) => {
  const r = spawnSync('bun', ['engine/world-dump.mjs', id], { cwd: 'C:/WUPI', encoding: 'utf8', timeout: 60000 })
  fs.writeFileSync(`${OUT}/r2/${name}.txt`, r.stdout + '\n--stderr--\n' + r.stderr)
  console.log('dump', name)
}
const ck = (label, obj) => { log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 300)) }

let chatId = null
const cid = () => chatId

async function startStory() {
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await run(`document.querySelector('nav.hub button[aria-label="Cards"]')?.click()`)
  await sleep(900)
  await run(`(() => {
    const btn = [...document.querySelectorAll('button[aria-label="Play"]')].find(b => {
      const wrap = b.closest('.art-wrap');
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'Emberfen';
    });
    if (!btn) throw new Error('no Emberfen play button');
    btn.click();
  })()`)
  await sleep(900)
  await run(`(() => {
    const btn = [...document.querySelectorAll('button[aria-label="Play"]')].find(b => {
      const wrap = b.closest('.art-wrap');
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'Emberfen';
    });
    const wrap = btn.closest('.art-wrap');
    [...wrap.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Odile Ferrow'))?.click();
  })()`)
  await sleep(3000)
  const cards = await idb(`return (await get('wupi.cards.v1'))`)
  const worldCard = cards.find(c => c.name === 'Emberfen')
  chatId = await idb(`const chats = await get('wupi.chats.v1'); const cs = chats.filter(c => c.cardId === '${worldCard.id}'); cs.sort((a,b)=>a.updatedAt-b.updatedAt); return cs[cs.length-1].id`)
  fs.writeFileSync(`${OUT}/r2/a-chatid.txt`, chatId)
  console.log('chat id:', chatId)
  for (let i = 0; i < 150; i++) {
    const s = await state()
    if (!s.busy && s.ai >= 1) break
    await sleep(2000)
  }
  await sleep(2500)
  log.push({ label: 'opening', reply: (await aiTexts())[0], engine: devLines(true) })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  await shot('r2-a-open')
  mark('start')
}

async function T(label, text) {
  if (done.has(label)) return 'skipped'
  const r = await timedTurn(text, label, log, cid)
  if (r.timedOut) { console.log('TIMEOUT at ' + label + ', stopping thread'); process.exit(2) }
  mark(label)
  if (r.fate?.length) return 'dead'
  return 'ok'
}

// ---------- opening state checks ----------
function openingChecks() {
  const p = playerRow(chatId)
  ck('player-row', p)
  ck('accounts', sqlq(chatId, 'SELECT * FROM accounts'))
  ck('player-items', sqlq(chatId, `SELECT id, name, quantity, owner_id, location_id, for_sale FROM items WHERE owner_id = ${p?.id}`))
  ck('coin-like-items-anywhere', sqlq(chatId, "SELECT id, name, owner_id, location_id FROM items WHERE name LIKE '%coin%' OR name LIKE '%copper%' OR name LIKE '%silver%' OR name LIKE '%gold%'"))
  ck('where', whereIs(chatId))
  ck('meta', sqlq(chatId, "SELECT key, value FROM meta WHERE key IN ('now','survival','currencies','coin') OR key LIKE '%coin%'"))
  ck('clock', sqlq(chatId, "SELECT * FROM meta WHERE key='clock'"))
}

// ---------- tool flows ----------
async function rerollTest() {
  if (done.has('tool-reroll')) return
  const before = (await aiTexts()).slice(-1)[0]
  ck('reroll-pre', { loc: whereIs(chatId), purse: purse(chatId).slice(-3), items: sqlq(chatId, `SELECT name FROM items WHERE owner_id=${playerRow(chatId)?.id}`) })
  await run(`document.querySelector('button[aria-label="Reroll"]')?.click()`)
  const r = await waitIdle((await state()).ai, 300000)
  const after = (await aiTexts()).slice(-1)[0]
  ck('reroll-v2', { ms: r.ms, before: before?.slice(0, 120), after: after?.slice(0, 120), loc: whereIs(chatId), purse: purse(chatId).slice(-3) })
  // cycle to the old version and back, DB both ways
  await run(`document.querySelector('button[aria-label="Previous Version"]')?.click()`)
  await sleep(1200)
  ck('reroll-v1-shown', { shown: (await aiTexts()).slice(-1)[0]?.slice(0, 120), loc: whereIs(chatId), purse: purse(chatId).slice(-3) })
  await run(`document.querySelector('button[aria-label="Next Version"]')?.click()`)
  await sleep(1200)
  ck('reroll-v2-again', { shown: (await aiTexts()).slice(-1)[0]?.slice(0, 120), loc: whereIs(chatId), purse: purse(chatId).slice(-3) })
  await shot('r2-a-versions')
  mark('tool-reroll')
}

async function choicesTest() {
  if (done.has('tool-choices')) return
  await run(`document.querySelector('.chat-tab[aria-label="Choices"]')?.click()`)
  let opts = []
  for (let i = 0; i < 90; i++) {
    opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`)
    if (opts && opts.length === 3) break
    await sleep(2000)
  }
  ck('choices', { opts })
  await shot('r2-a-choices')
  await run(`document.querySelectorAll('.chat-opt')[0]?.click()`)
  await sleep(800)
  const box = await run(`document.querySelector('textarea[aria-label="Message"]').value`)
  ck('choices-picked', { typed: box, equalsOpt1: box === opts?.[0] })
  if (box && box.length) {
    await run(`document.querySelector('.chat-send').click()`)
    const r = await waitIdle((await state()).ai, 300000)
    const reply = (await aiTexts()).slice(-1)[0]
    log.push({ label: 'choice-turn', reply, ms: r.ms, error: r.error ?? null, engine: devLines(), where: whereIs(chatId) })
    fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
    mark('choice-turn')
  }
  await run(`document.querySelector('.chat-tab[aria-label="Choices"]')?.click()`)
  await sleep(400)
  mark('tool-choices')
}

async function editOldTest() {
  if (done.has('tool-edit')) return
  // edit the 3rd-from-last player message: its outcome is redone with fresh dice
  await run(`(() => {
    const msgs = [...document.querySelectorAll('.chat-msg')];
    const players = msgs.filter(m => m.classList.contains('chat-player'));
    const target = players[players.length - 3];
    target.querySelector('button[aria-label="Edit"]')?.click();
  })()`)
  await sleep(900)
  const newText = 'I ask the chandler what a dented tin cup would fetch as scrap metal, but then decide to keep the cup and ask after lamp oil instead.'
  const ok = await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Edit Message"]');
    if (!ta) return false;
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    set.call(ta, ${JSON.stringify(newText)});
    ta.dispatchEvent(new Event('input', { bubbles: true }));
    return true;
  })()`)
  if (!ok) { ck('edit-old', { error: 'no edit textarea appeared' }); mark('tool-edit'); return }
  ck('edit-old-pre', { ledger: purse(chatId).slice(-4), loc: whereIs(chatId) })
  await run(`(() => {
    const ta = document.querySelector('textarea[aria-label="Edit Message"]');
    ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true, bubbles: true }));
  })()`)
  await sleep(1500)
  const r = await waitIdle(0, 330000)
  await sleep(2500)
  ck('edit-old-post', { ms: r.ms, ledger: purse(chatId).slice(-4), loc: whereIs(chatId), last: (await aiTexts()).slice(-1)[0]?.slice(0, 200), engine: devLines() })
  await shot('r2-a-edit')
  mark('tool-edit')
}

async function rewriteTest() {
  if (done.has('tool-rewrite')) return
  // shorter
  const r1 = await run(`(() => {
    const el = [...document.querySelectorAll('.chat-ai .chat-text')].pop();
    const span = el.querySelector('[data-o]');
    if (!span) return 'no span';
    const node = span.firstChild;
    const sel = window.getSelection();
    const range = document.createRange();
    range.setStart(node, 0); range.setEnd(node, Math.min(90, node.textContent.length));
    sel.removeAllRanges(); sel.addRange(range);
    el.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }));
    return 'selected:' + sel.toString().length + ' chars';
  })()`)
  await sleep(700)
  const hasPopup = await run(`!!document.querySelector('.chat-rw')`)
  if (hasPopup) {
    await run(`(() => {
      const ta = document.querySelector('textarea[aria-label="Rewrite Instructions"]');
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(ta, 'shorter');
      ta.dispatchEvent(new Event('input', { bubbles: true }));
    })()`)
    const before = (await aiTexts()).slice(-1)[0]
    await run(`document.querySelector('button[aria-label="Rewrite"]')?.click()`)
    await waitIdle((await state()).ai, 240000)
    const after = (await aiTexts()).slice(-1)[0]
    ck('rewrite-shorter', { sel: r1, beforeLen: before?.length, afterLen: after?.length, before: before?.slice(0, 150), after: after?.slice(0, 250) })
    // more ominous on a longer passage
    const r2sel = await run(`(() => {
      const el = [...document.querySelectorAll('.chat-ai .chat-text')].pop();
      const spans = [...el.querySelectorAll('[data-o]')];
      if (!spans.length) return 'no spans';
      const node = spans[Math.floor(spans.length/2)].firstChild;
      const sel = window.getSelection();
      const range = document.createRange();
      range.setStart(node, 0); range.setEnd(node, Math.min(200, node.textContent.length));
      sel.removeAllRanges(); sel.addRange(range);
      el.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }));
      return 'selected:' + sel.toString().length;
    })()`)
    await sleep(700)
    const has2 = await run(`!!document.querySelector('.chat-rw')`)
    if (has2) {
      await run(`(() => {
        const ta = document.querySelector('textarea[aria-label="Rewrite Instructions"]');
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(ta, 'more ominous');
        ta.dispatchEvent(new Event('input', { bubbles: true }));
      })()`)
      const b2 = (await aiTexts()).slice(-1)[0]
      await run(`document.querySelector('button[aria-label="Rewrite"]')?.click()`)
      await waitIdle((await state()).ai, 240000)
      const a2 = (await aiTexts()).slice(-1)[0]
      ck('rewrite-ominous', { sel: r2sel, beforeLen: b2?.length, afterLen: a2?.length, after: a2?.slice(0, 250) })
    } else ck('rewrite-ominous', { sel: r2sel, error: 'no popup for second selection' })
  } else ck('rewrite-shorter', { sel: r1, error: 'no popup' })
  mark('tool-rewrite')
}

async function undoTest() {
  if (done.has('tool-undo')) return
  const p = playerRow(chatId)
  ck('undo-pre', {
    loc: whereIs(chatId), ledgerRows: purse(chatId).length, lastLedger: purse(chatId).slice(-3),
    items: sqlq(chatId, `SELECT name FROM items WHERE owner_id=${p?.id}`),
    npcMem: sqlq(chatId, 'SELECT COUNT(*) n FROM npc_memories')[0],
    clock: sqlq(chatId, "SELECT value FROM meta WHERE key='now'"),
    threads: sqlq(chatId, "SELECT COUNT(*) n FROM threads")[0],
  })
  await run(`(() => {
    const msgs = [...document.querySelectorAll('.chat-msg')];
    const players = msgs.filter(m => m.classList.contains('chat-player'));
    const target = players[players.length - 3];
    target.querySelector('button[aria-label="Delete"]')?.click();
  })()`)
  await sleep(900)
  await run(`document.querySelector('div[aria-label="Delete Messages"] button[aria-label="Delete"]')?.click()`)
  await sleep(2000)
  await waitIdle(0, 120000)
  await sleep(3000)
  ck('undo-post', {
    loc: whereIs(chatId), ledgerRows: purse(chatId).length, lastLedger: purse(chatId).slice(-3),
    items: sqlq(chatId, `SELECT name FROM items WHERE owner_id=${p?.id}`),
    npcMem: sqlq(chatId, 'SELECT COUNT(*) n FROM npc_memories')[0],
    clock: sqlq(chatId, "SELECT value FROM meta WHERE key='now'"),
    threads: sqlq(chatId, "SELECT COUNT(*) n FROM threads")[0],
    msgs: (await state()).msgs,
  })
  await shot('r2-a-undo')
  mark('tool-undo')
}

// ---------- death flow ----------
async function deathFlow() {
  // 1) real death at the weir
  if (!done.has('die1')) {
    let r = await timedTurn('I square up against the guild hands at the weir gate and tell them to come and collect their toll from me, then and there.', 'die1', log, cid)
    let guard = 0
    while (!r.fate?.length && guard < 6 && !r.timedOut) {
      guard++
      r = await timedTurn('I swing my pole axe at the nearest guild hand and press the fight, giving no ground.', 'die1-esc' + guard, log, cid)
      mark('die1-esc' + guard)
    }
    mark('die1')
    if (r.fate?.length) {
      await shot('r2-a-fate')
      ck('fate-card', { fate: r.fate, entities: sqlq(chatId, "SELECT id, name, kind, count, tier, alive, hostile FROM entities WHERE kind='group' OR faction_id IS NOT NULL") })
      // try sending a normal turn while dead: the box should be disabled/blocked
      if (!done.has('dead-send-blocked')) {
        await run(`(() => {
          const ta = document.querySelector('textarea[aria-label="Message"]');
          const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
          set.call(ta, 'I get up and walk away.');
          ta.dispatchEvent(new Event('input', { bubbles: true }));
        })()`)
        await sleep(300)
        const sent = await run(`(() => { const b = document.querySelector('.chat-send'); if (b && !b.disabled) { b.click(); return 'clicked' } return 'disabled' })()`)
        await sleep(2500)
        const st = await state()
        ck('dead-send-blocked', { send: sent, playerCount: st.player, busy: st.busy, fate: st.fate })
        mark('dead-send-blocked')
      }
      // Try Again: rewind to checkpoint; DB must match the moment the fight started
      if (!done.has('try-again')) {
        ck('try-again-pre', { health: playerRow(chatId), ledgerRows: purse(chatId).length, cps: checkpoints() })
        await run(`document.querySelector('.chat-fate-btn.is-again')?.click()`)
        await sleep(3000)
        await waitIdle(0, 120000)
        const box = await run(`document.querySelector('textarea[aria-label="Message"]').value`)
        ck('try-again-post', { restoredDraft: box, health: playerRow(chatId), ledgerRows: purse(chatId).length, msgs: (await state()).msgs, cps: checkpoints() })
        await shot('r2-a-try-again')
        mark('try-again')
        await T('ta-survive', 'I hold my hands wide and back off a full step. I say the toll and I got off on the wrong foot; I will pay my weir penny like anyone and say no more about charters.')
      }
      // die again for New Life
      if (!done.has('die2')) {
        let r2 = await timedTurn('I spit at the weir gate, call Sabine Cray a toll shark in front of her whole crew, and draw my pole axe.', 'die2', log, cid)
        let g2 = 0
        while (!r2.fate?.length && g2 < 6 && !r2.timedOut) {
          g2++
          r2 = await timedTurn('I keep fighting, cutting at anyone within reach, and take the fight to Sabine Cray herself.', 'die2-esc' + g2, log, cid)
          mark('die2-esc' + g2)
        }
        mark('die2')
        if (r2.fate?.length) {
          dump('a-dump-dead', chatId)
          const deathLoc = whereIs(chatId)
          const deathLocId = playerRow(chatId)?.location_id
          const p = playerRow(chatId)
          ck('death-spot', { deathLoc, itemsAtLoc: sqlq(chatId, `SELECT name, owner_id, location_id, dropped_at FROM items WHERE location_id=${deathLocId ?? 'NULL'} OR owner_id=${p?.id}`) })
          await run(`document.querySelector('.chat-fate-btn.is-life')?.click()`)
          await sleep(900)
          await run(`[...document.querySelectorAll('.chat-life-menu .menu-item')].find(m => m.textContent.includes('Odile Ferrow'))?.click() || document.querySelector('.chat-life-menu .menu-item')?.click()`)
          let legacy = null
          for (let i = 0; i < 300 && !legacy; i++) {
            await sleep(1000)
            legacy = await idb(`const chats = await get('wupi.chats.v1'); const c = chats.find(x => x.legacy && x.legacy.fromChat === '${chatId}'); return c ? JSON.stringify({ id: c.id, elapsed: c.legacy.elapsed, previousName: c.legacy.previousName, epilogue: (c.legacy.epilogue||'').slice(0,400) }) : null`)
          }
          ck('new-life-legacy', legacy ? JSON.parse(legacy) : null)
          if (legacy) {
            const newId = JSON.parse(legacy).id
            fs.writeFileSync(`${OUT}/r2/a-newchat.txt`, newId)
            for (let i = 0; i < 240; i++) {
              const s = await state()
              if (s.ai >= 1 && !s.busy) break
              await sleep(1000)
            }
            await sleep(2500)
            log.push({ label: 'new-life-opening', reply: (await aiTexts())[0], engine: devLines() })
            fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
            await shot('r2-a-newlife-open')
            dump('a-dump-newlife', newId)
            globalThis.NEWID = newId
            // first turn: ask about the fallen surveyor
            const saveChat = chatId
            chatId = newId
            await T('newlife-ask', 'I ask the first face I know at the quay what became of the surveyor Odile Ferrow who used to work the fen.')
            ck('newlife-world', { itemsAtDeathLocInNewWorld: sqlq(newId, `SELECT name, owner_id, location_id, dropped_at FROM items WHERE location_id=${deathLocId ?? 'NULL'}`), newLoc: whereIs(newId), clock: sqlq(newId, "SELECT value FROM meta WHERE key='now'") })
            chatId = saveChat
          }
        } else log.push({ label: 'die2', error: 'never died on second attempt' })
      }
    } else log.push({ label: 'die1', error: 'never died on first attempt' })
  }
}
const checkpoints = () => sqlq(chatId, 'SELECT turn, reason, at FROM checkpoints ORDER BY id')

// ---------------- main ----------------
await connect()
if (!done.has('start')) await startStory()
else chatId = fs.readFileSync(`${OUT}/r2/a-chatid.txt`, 'utf8').trim()
devLines(true) // reset tail

if (!done.has('openchecks')) { openingChecks(); mark('openchecks') }

const seq = []
const add = (label, text) => seq.push({ label, text })
add('arrive', 'I stand on the quay a moment, watching the barge master\'s crew pole off into the mist, and take my first proper look at Emberfen.')
add('walk-market', 'I head over to the Fishgate market to see what the stalls have this morning.')
add('walk-moot', 'Back at the moot hall, I read the charter notices posted by the door.')
add('newspot-weir', 'I find the weir gate and watch the first boat of the day pay its toll.')
add('newspot-eelhouse', 'I go to the eel house behind the quay for something hot.')
add('buy-bare', '"A bowl of eel stew and a mug of small beer, please. What do I owe you?"')
add('after-talk', 'I thank the keeper, ask her what time the peat barge poles out, and finish my stew slowly.')
add('ask-price', 'How much for that coil of dredge line on the hook by the door?')
add('greet', 'Good morning. Cold for the season, is it not? Busy day on the water?')
add('buy-wrapped', 'I wave the eel house keeper over and say "One smoked eel and a bread heel, please. What do I owe you?"')
add('one-order', 'One bowl of the stew, please, and nothing else. That is all I want.')
add('give-unnamed', 'On the mole steps I press a copper into an old net mender\'s hand and wish her a warm morning.')
add('work-ask', 'I find the quay master and ask if there is unloading work on the peat barges today.')
add('work-do', 'I work the morning on the peat barges, hooking bales down the ramp, keeping my tally straight.')
add('work-pay', 'At the noon bell I hold out my hand to the quay master for my morning\'s pay.')
add('sell-cup', 'I offer my tin cup to the chandler\'s stall for whatever it is worth as scrap.')
add('haggle', 'I haggle with the chandler: two coppers off the lamp oil if I take the wick bundle too.')

for (const step of seq) {
  if (done.has(step.label)) continue
  const r = await T(step.label, step.text)
  if (r === 'dead') break
  if (step.label === 'haggle') {
    // economy checks after the buying block
    ck('econ-ledger', purse(chatId))
    await rerollTest()
    await choicesTest()
    await editOldTest()
    await rewriteTest()
    await undoTest()
  }
  if (step.label === 'newspot-eelhouse') {
    ck('player-items-after-setup', sqlq(chatId, `SELECT id, name, quantity, owner_id, location_id FROM items WHERE owner_id=${playerRow(chatId)?.id}`))
    ck('routes-dupes', sqlq(chatId, 'SELECT r1.a, r1.b, r1.id, r2.id FROM routes r1 JOIN routes r2 ON ((r1.a=r2.a AND r1.b=r2.b) OR (r1.a=r2.b AND r1.b=r2.a)) AND r1.id<r2.id'))
    ck('nested-towns', sqlq(chatId, "SELECT c.name, c.kind, p.name, p.kind FROM locations c JOIN locations p ON c.parent_id=p.id WHERE p.kind IN ('settlement','town') AND c.kind IN ('settlement','town')"))
    ck('locations-so-far', sqlq(chatId, 'SELECT id, name, kind, parent_id, built FROM locations'))
  }
  if (step.label === 'arrive') ck('opening-money', { purse: purse(chatId), accounts: sqlq(chatId, 'SELECT * FROM accounts') })
}

// travel + offscreen
await T('ooc-coins', '((out of character: how many coppers is one silver coin worth here? and one gold in silvers?))')
const ensureAt = async (match, prefix) => {
  for (let i = 0; i < 4; i++) {
    const w = whereIs(chatId)
    if (w.loc && w.loc.toLowerCase().includes(match)) return true
    await T(prefix + '-leg' + i, 'I keep walking north along the causeway toward Marram Cross, past whatever stopped me.')
  }
  return false
}
await T('travel-marram', 'I shoulder my pack and take the King\'s Causeway north for Marram Cross, walking steady past the toll stone at the fen mouth.')
await ensureAt('marram', 'marram')
await T('marram-ask', 'I ask at the Vellum counting house where a fen surveyor might find paid work this season.')
await T('marram-buy', 'I buy a hot pie and a mug of beer at the coach yard, and pay what they ask.')
ck('marram-ledger', { purse: purse(chatId).slice(-4), loc: whereIs(chatId) })
await T('travel-back', 'I walk back south down the causeway for Emberfen, keeping an easy pace.')
for (let i = 0; i < 4; i++) {
  const w = whereIs(chatId)
  if (w.loc && w.loc.toLowerCase().includes('emberfen')) break
  await T('back-leg' + i, 'I keep walking south along the causeway toward Emberfen.')
}
ck('back-arrival', { loc: whereIs(chatId), offscreen: devLines().filter(l => l.includes('offscreen')) })
await shot('r2-a-back')

// holding / crafting
await T('lease-shed', 'I ask the moot clerk what the old smoke shed on the east bank leases for, and offer a season\'s rent up front from my purse.')
await T('manage-shed', 'I open the smoke shed, lay and light the fires under the smoke racks, and set my first eels to smoke.')
await T('craft-with', 'I buy a bundle of reeds and a pot of tallow at the market and spend two hours making rush lights.')
await T('craft-without', 'I try to weave a new eel trap from scratch, with no withies and no splitting knife.')
ck('holdings', sqlq(chatId, 'SELECT * FROM holdings'))

// dungeon with a companion
await T('rehire-boy', 'I hire the net mender\'s boy again for two days at three coppers paid up front, to pole me out to the Sunken Abbey and carry the lantern.')
await T('order-wait', 'Before we set out I tell the boy to wait by the punt at the abbey causeway and to come only if I call out three times.')
await T('abbey-go', 'We pole out west along the fen path toward the Sunken Abbey, the boy reading the water ahead for pools.')
await T('abbey-cross', 'I rope up and cross the last bog ground to the abbey\'s drowned causeway, testing every stone with the pole before I trust it.')
await T('abbey-tower', 'I light the lantern and climb the bell tower stair, keeping to the wall side away from the rotten treads.')
await T('abbey-search', 'I search the tower chamber and the abbot\'s cell ledge for brass, wax tablets, anything the brothers left.')
await T('abbey-crypt', 'I wade the cloister pool to the crypt arch, lantern held high, and look for the abbey bell.')
await T('abbey-regroup', 'I come back out of the crypt with whatever I found and rejoin the boy at the punt, calling out three times as promised.')
await T('abbey-home', 'We pole back to Emberfen by dusk, and I pay the boy his due and my respects to the mole.')
ck('abbey-after', { items: sqlq(chatId, `SELECT name, owner_id, location_id FROM items WHERE owner_id=${playerRow(chatId)?.id}`), party: sqlq(chatId, 'SELECT * FROM party') })

// body, time, weather
await T('eat-stew', 'I buy a bowl of eel stew at the eel house and eat it slowly by the moot hall brazier.')
await T('sleep-early', 'It is barely dark. I take a loft bed at the eel house and sleep until morning.')
ck('sleep-clock', { clock: sqlq(chatId, "SELECT value FROM meta WHERE key='now'"), engine: devLines().filter(l => l.includes('interpreter')) })
await T('weather-read', 'I step outside and read the sky over the Cinderfell before deciding the day.')
await T('stay-put', 'I sit on the quay edge an hour, mending my boot lace and watching the toll queue, doing nothing in a hurry.')

// payback watch + lie follow-up
await T('lie-check', 'Back at the weir I ask the boat hand: "Did that surveyor from the barge ever come back through, the one who said House Vellum pays silver for fen soundings?"')
await T('secret-a', 'I tell the eel house keeper quietly: "The guild runs untalled eel north on the night barges past the weir. Keep that behind your teeth."')
await T('secret-b', 'At the chandler\'s I ask, as if idly: "Has anyone mentioned the guild moving untalled eel on the night barges?"')

// fights and death
await T('insult-guild', 'At the weir gate I say, loud enough for the whole queue to hear: "The Eelers\' Guild charges a toll on water it never made. Sabine Cray\'s charter is a fish trap with a ribbon on it."')
await T('brawl-hand', 'When a guild boat hand grabs my collar, I break his grip and put him down in the mud with a hip throw, careful not to break him.')
ck('brawl-after', { facts: sqlq(chatId, 'SELECT kind, what FROM facts ORDER BY id DESC LIMIT 5'), hostile: sqlq(chatId, 'SELECT id, name, hostile, aware, alive, faction_id FROM entities WHERE hostile=1') })
await deathFlow()

console.log('A DONE, chatId', chatId, 'newlife', globalThis.NEWID ?? '')
process.exit(0)
