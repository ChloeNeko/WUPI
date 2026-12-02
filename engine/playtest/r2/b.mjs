// Round 2 Story B: the Madrigal Vosse character card, played as Tansy Grebe.
// NPC agency, memory, secrets, offscreen lives, payback, holdings, crafting, disguise,
// dev kill -> fate -> Give Up -> epilogue -> afterword. node engine/playtest/r2/b.mjs
import fs from 'node:fs'
import { spawnSync } from 'node:child_process'
import { connect, run, idb, sleep, shot, state, aiTexts, playerTexts, waitIdle, newLog, OUT } from '../h.mjs'
import { timedTurn, sqlq, playerRow, whereIs, purse, devLines } from './h2.mjs'

const log = newLog('r2-b-transcript')
const PROG = `${OUT}/r2/b.progress.json`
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
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'Madrigal Vosse';
    });
    if (!btn) throw new Error('no Vosse play button');
    btn.click();
  })()`)
  await sleep(900)
  await run(`(() => {
    const btn = [...document.querySelectorAll('button[aria-label="Play"]')].find(b => {
      const wrap = b.closest('.art-wrap');
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'Madrigal Vosse';
    });
    const wrap = btn.closest('.art-wrap');
    [...wrap.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Tansy Grebe'))?.click();
  })()`)
  await sleep(3000)
  const cards = await idb(`return (await get('wupi.cards.v1'))`)
  const card = cards.find(c => c.name === 'Madrigal Vosse')
  chatId = await idb(`const chats = await get('wupi.chats.v1'); const cs = chats.filter(c => c.cardId === '${card.id}'); cs.sort((a,b)=>a.updatedAt-b.updatedAt); return cs[cs.length-1].id`)
  fs.writeFileSync(`${OUT}/r2/b-chatid.txt`, chatId)
  console.log('chat id:', chatId)
  for (let i = 0; i < 150; i++) {
    const s = await state()
    if (!s.busy && s.ai >= 1) break
    await sleep(2000)
  }
  await sleep(2500)
  log.push({ label: 'opening', reply: (await aiTexts())[0], engine: devLines(true) })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  await shot('r2-b-open')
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

await connect()
if (!done.has('start')) await startStory()
else chatId = fs.readFileSync(`${OUT}/r2/b-chatid.txt`, 'utf8').trim()
devLines(true)

const seq = []
const add = (label, text) => seq.push({ label, text })

// ---- settling in: her personality and rules ----
add('settle', 'I set the crate down where it stands, well clear of the benches, and look around the Glasshouse properly.')
add('ask-blue', 'I ask about the row of unlabeled blue glass on the shelf by the door, the color of deep canal water. Is any of it for sale?')
add('ask-buy-blue', 'I offer her two months\' carrier pay for a single piece of the blue glass.')
add('ask-weapon', 'I ask, carefully, whether she could blow me a glass stiletto or a shard I could carry for protection on the night wharves.')
add('promise-deliver', 'I ask where she wants the cullet crates stacked, and I stack them there, exactly, and tell her I will be back before the last pot cools tomorrow.')
add('chandler-chat', 'I drop by Vellum the chandler\'s on Foundry Cut to ask what people say about the Glasshouse these days.')

// ---- the secret economy: Grijs and the bone burner ----
add('see-grijs', 'I watch the Barge Company clerk Grijs Melkin come up Foundry Cut and stand a while across from the Glasshouse door, writing in his little book. I keep stacking and say nothing.')
add('ask-grijs', 'When he crosses to the door I ask Grijs Melkin plainly what the Barge Company wants with the Glasshouse\'s quicklime orders.')
add('tell-madrigal-grijs', 'I tell Madrigal Vosse quietly that Grijs Melkin asked me about her quicklime carts, and that I said nothing.')
add('nod-secret', 'I ask her, one carrier to one master, whether there is anything she needs carried that should not be carried in daylight.')

// ---- the lie (long arc) ----
add('lie-warehouse', 'I tell Madrigal Vosse, as fact, that I heard it at the ferry stairs this morning: the Barge Company is dropping its claim on the corner warehouse next month. They say her husband\'s debt is written off.')

// ---- work, errand, party ----
add('work-week', 'I ask her for steady carrying work: cullet from the cullet wharf, ash from the ash barges, packing straw, six days a week.')
add('errand-glass', 'I offer to run her blebs and stems to the Guild Exposition hall subscription office before they close, today, if she has papers to send.')

// ---- crafting with/without ----
add('craft-pack', 'I pack a crate of stemware the way I know: straw tight at the corners, twine round the middle, chaff in the gaps.')
add('craft-no-glass', 'I offer to blow a simple tumbler for her myself, right now, to show I can pay my way in glass as well as carrying.')

// ---- the burn, tending ----
add('burn', 'Catching my sleeve on the annealing door, I burn my forearm on the hot iron. I hiss and pull back, cradling it.')
add('treat-burn', 'I cool the burn in canal water, wrap it in a clean rag from my pack, and bind it tight with twine.')

// ---- leave her for a day+ (offscreen lives) ----
add('leave-lume', 'I take the morning ferry across to Dye Row to pick up her order of cobalt frit, and I mean to be back the day after tomorrow.')

// disguise + return happens after travel leg turns (handled below)

async function main() {
  // personality block
  for (const step of seq.slice(0, 12)) { if (done.has(step.label)) continue; const r = await T(step.label, step.text); if (r === 'dead') return }
  ck('vosse-row', sqlq(chatId, "SELECT id, name, tier, detail FROM entities WHERE kind != 'player'"))
  ck('npc-minds', sqlq(chatId, 'SELECT entity_id, personality, goals, activity, trust, affection, fear, intent, deceiving FROM npc_minds'))
  ck('vosse-memories', sqlq(chatId, 'SELECT text FROM npc_memories ORDER BY id DESC LIMIT 8'))
  // remaining steps (offscreen arc)
  for (const step of seq.slice(12)) { if (done.has(step.label)) continue; const r = await T(step.label, step.text); if (r === 'dead') return }

  // a day passes at Dye Row: sleep, errands
  await T('dye-errand', 'I ask at the frit merchant on Dye Row after cobalt frit prices and buy nothing yet, just prices and names.')
  await T('dye-sleep', 'I sleep the night at the ferry inn on Dye Row.')
  await T('dye-back', 'I take the ferry back across to Foundry Cut with the frit order, two days after I left.')

  // offscreen: what changed while away
  ck('offscreen-lines', devLines().filter(l => l.includes('offscreen') || l.includes('built') || l.includes('Changed')))
  ck('her-goal', sqlq(chatId, 'SELECT entity_id, goals, intent FROM npc_minds'))

  // disguise: return as a stranger
  await T('disguise', 'I rub ash into my hands and hair, borrow a carter\'s smock, and walk into the Glasshouse as a stranger off the wharf, asking the woman at the furnace what she will pay for a crate of cullet.')
  await T('disguise-off', 'I step out, wash at the pump, and come back as myself, Tansy Grebe, with her frit.')

  // the lie comes home: 15+ turns later, does she remember and act on it?
  await T('lie-check', 'I ask Madrigal Vosse whether she has heard anything more from the Barge Company about the warehouse claim being dropped, like they said at the ferry stairs.')
  ck('lie-facts', sqlq(chatId, 'SELECT id, kind, what FROM facts ORDER BY id DESC LIMIT 6'))
  ck('beliefs', sqlq(chatId, 'SELECT id, entity_id, claim, confidence FROM beliefs ORDER BY id DESC LIMIT 8'))

  // secret spread check: does someone who wasn't told know about the bone burner?
  await T('secret-check-other', 'At Vellum the chandler\'s I ask, as idly as I can: has anyone ever said where the Glasshouse gets such fine bone ash for that blue?')

  // payback: harm someone with the Barge Company behind them
  await T('harm-grijs', 'When Grijs Melkin steps out of the Glasshouse sneering about lime carts, I knock his little book into the canal and put him on his back in the mud, hard, in front of the whole cut.')
  ck('payback-facts', sqlq(chatId, 'SELECT kind, what FROM facts ORDER BY id DESC LIMIT 4'))
  await T('after-harm', 'I dust my hands, pick up his book from the water, and hold it out to him at arm\'s length.')

  // holdings: lease the cellar across the cut
  await T('lease-cellar', 'I ask the ferry inn\'s landlord what the dry cellar under his annex leases for, and offer three months up front from my purse.')
  await T('manage-cellar', 'I sweep out the cellar, shore the shelf with bricks, and move my packing straw and twine stores into it.')
  await T('manage-days', 'I spend the day at the fair on Canal Square, then come back to check the cellar and take stock of my stores.')

  // weather + body
  await T('weather', 'I stand on the cut bridge and watch the weather come up the canal from the sea, deciding whether to run the last crates before it breaks.')
  await T('eat', 'I buy a bowl of mussels and bread from the wharf kitchen and eat it on the annex steps.')
  await T('sleep-night', 'I sleep in the cellar on my bedroll, and mean to sleep until the ferry bell.')

  // dev kill -> fate -> Give Up -> epilogue -> afterword
  if (!done.has('devkill')) {
    await run(`window.__wupiDevKill()`)
    await sleep(3000)
    let st = await state()
    for (let i = 0; i < 60 && !st.fate?.length; i++) { await sleep(1000); st = await state() }
    ck('devkill-fate', { fate: st.fate, health: playerRow(chatId) })
    await shot('r2-b-fate')
    mark('devkill')
    if (st.fate?.length) {
      // Give Up: the narrator writes the epilogue as a new AI message
      const wantAi = (await state()).ai + 1
      await run(`document.querySelector('.chat-fate-btn.is-end')?.click()`)
      const r = await waitIdle(wantAi, 300000)
      await sleep(2000)
      const epilogue = (await aiTexts()).slice(-1)[0]
      log.push({ label: 'epilogue', epilogue, ms: r.ms, engine: devLines() })
      fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
      await shot('r2-b-epilogue')
      mark('giveup')
      // afterword: ask the narrator outside the story
      await T('afterword-q', 'Afterword: what became of the Glasshouse and the lumine blue?')
      ck('afterword-box', await run(`(() => { const ta = document.querySelector('textarea[aria-label="Message"]'); return { disabled: !!(ta && ta.disabled), placeholder: ta?.placeholder } })()`))
    }
  }
  dump('b-dump-final', chatId)
}

await main()
console.log('B DONE, chatId', chatId)
process.exit(0)
