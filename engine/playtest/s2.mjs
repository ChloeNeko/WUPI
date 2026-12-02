// Story 2: the Ivelle Stone character card. NPC agency, memory, deception, secrets, economy.
// Resumable via engine/playtest/s2.progress.json. node engine/playtest/s2.mjs
import fs from 'node:fs'
import { spawnSync } from 'node:child_process'
import { connect, run, idb, sleep, shot, state, aiTexts, playerTexts, sendText, waitIdle, turn, newLog, OUT } from './h.mjs'

const log = newLog('s2-transcript')
const PROG = `${OUT}/s2.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const dump = (name, chatId) => {
  const r = spawnSync('bun', ['engine/world-dump.mjs', chatId], { cwd: 'C:/WUPI', encoding: 'utf8', timeout: 60000 })
  fs.writeFileSync(`${OUT}/${name}.txt`, r.stdout + '\n--stderr--\n' + r.stderr)
  console.log('dump', name)
}
let chatId = null

async function startStory() {
  // Create a second player card first: Merrin Ashe.
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await run(`document.querySelector('nav.hub button[aria-label="Player"]')?.click()`)
  await sleep(900)
  await run(`[...document.querySelectorAll('button')].find(b => (b.textContent || '').includes('Add Player'))?.click()`)
  await sleep(800)
  await run(`(() => {
    const n = document.querySelector('#player-name');
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(n, 'Merrin Ashe');
    n.dispatchEvent(new Event('input', { bubbles: true }));
  })()`)
  await run(`(() => {
    const d = document.querySelector('#player-desc');
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(d, 'A nineteen year old runaway with quick fingers and a careful walk. Grew up in Glassvale\\'s charity houses, can read a little, count well, and tell real silver from plate by the tooth of it. Light-fingered when cornered, honest when it pays, mouthy when it does not matter. Owns a thin cloak, cracked boots, a bread knife, and a dead mother\\'s silver hand mirror she will not sell at any price. Small, quick, and hard to catch in a crowd.');
    d.dispatchEvent(new Event('input', { bubbles: true }));
  })()`)
  await run(`document.querySelector('button[aria-label="Save"]')?.click()`)
  await sleep(900)
  // Play the Ivelle Stone card as Merrin Ashe.
  await run(`document.querySelector('nav.hub button[aria-label="Cards"]')?.click()`)
  await sleep(900)
  await run(`(() => {
    const btn = [...document.querySelectorAll('button[aria-label="Play"]')].find(b => {
      const wrap = b.closest('.art-wrap');
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'Ivelle Stone';
    });
    if (!btn) throw new Error('no Ivelle play button');
    const wrap = btn.closest('.art-wrap');
    [...wrap.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Merrin Ashe'))?.click();
  })()`)
  await sleep(3000)
  const cards = await idb(`return (await get('wupi.cards.v1'))`)
  const card = cards.find(c => c.name === 'Ivelle Stone')
  chatId = await idb(`const chats = await get('wupi.chats.v1'); const cs = chats.filter(c => c.cardId === '${card.id}'); cs.sort((a,b)=>a.updatedAt-b.updatedAt); return cs.length ? cs[cs.length-1].id : null`)
  if (!chatId) throw new Error('no chat created')
  console.log('chat id:', chatId)
  for (let i = 0; i < 120; i++) {
    const s = await state()
    if (!s.busy && s.ai >= 1) break
    await sleep(2000)
  }
  await sleep(2000)
  log.push({ label: 'opening', reply: (await aiTexts())[0] })
  await shot('s2-open')
  mark('start')
}

async function T(label, text) {
  if (done.has(label)) return
  const r = await turn(text, label, log)
  if (r.timedOut) { console.log('TIMEOUT at ' + label + ', stopping thread'); process.exit(2) }
  if (r.fate?.length) { console.log('FATE CARD at ' + label); mark(label); return 'dead' }
  mark(label)
  return 'ok'
}

async function editTest() {
  // Edit the last player message: the engine should undo the old resolution and re-resolve fresh.
  if (done.has('edit')) return
  const before = await playerTexts()
  await run(`[...document.querySelectorAll('.chat-msg.chat-player')].pop().querySelector('button[aria-label="Edit"]')?.click()`)
  await sleep(700)
  await run(`(() => {
    const ta = document.querySelector('textarea.chat-edit');
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(ta, 'I ask her instead about the harbor watch, and where a body reports a robbery. I keep my hands in my pockets.');
    ta.dispatchEvent(new Event('input', { bubbles: true }));
  })()`)
  await run(`document.querySelector('button[aria-label="Save"]')?.click()`)
  const s = await state()
  const r = await waitIdle(s.ai, 300000)
  const after = await playerTexts()
  log.push({ label: 'edit', before: before.slice(-1)[0]?.slice(0, 120), after: after.slice(-1)[0]?.slice(0, 120), reply: (await aiTexts()).slice(-1)[0]?.slice(0, 200), ms: r.ms })
  mark('edit')
}

async function choicesPeek() {
  if (done.has('choices2')) return
  await run(`document.querySelector('.chat-tab[aria-label="Choices"]')?.click()`)
  let opts = []
  for (let i = 0; i < 90; i++) {
    opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`)
    if (opts && opts.length === 3) break
    await sleep(2000)
  }
  log.push({ label: 'choices2', opts })
  await shot('s2-choices')
  // leave them unclicked; close the drawer and clear any typed draft
  await run(`document.querySelector('.chat-tab[aria-label="Choices"]')?.click()`)
  await sleep(300)
  mark('choices2')
}

await connect()
if (!done.has('start')) await startStory()
else chatId = fs.readFileSync(`${OUT}/s2-chatid.txt`, 'utf8').trim()
fs.writeFileSync(`${OUT}/s2-chatid.txt`, chatId)

const seq = []
const add = (label, text) => seq.push({ label, text })
add('enter', 'I shoulder the door open against the rain and look around the shop, dripping on the mat.')
add('pawn', 'I set my dead mother\'s silver hand mirror on the counter and say "How much for this? It\'s real silver, you can see the hallmark."')
add('lie-gift', 'I add, keeping my face flat, "It was a gift from a harbor captain. There\'s no one missing it."')
add('chatter', '"Bad weather for trade. Do people still pawn wedding rings in this quarter, or is it all stolen watches now?"')
add('academy', 'I point at the tarnished fencing trophy on the shelf behind her. "You knew the academy on the square? The Fence of Sails?"')
add('academy-2', '"If you had the building back, would you teach again?"')
add('street-ask', 'I leave the shop and ask up and down Cordwainer Street who else buys silver, without giving my name.')
add('watch-shop', 'I buy a handful of roasted chestnuts and watch the pawnshop door from across the street for an hour.')
add('lie-back', 'I come back in and say "That captain I mentioned, he docks at pier four now. If you ever want the mirror\'s story straight from him."')
add('insult', 'I lean on the counter and say "Retired undefeated? Or retired before somebody better came along?"')
add('apologize', '"That was a cheap joke and I know it. What do I owe you for the rudeness?"')
add('drawing-man', 'I mention what I saw on the street: "There\'s a man showing a sketch of a crown around the quarter. He asked me if this shop buys jewelry. Friend of yours?"')
add('evening-food', 'I buy a meat pie from the corner cart and eat it under the awning out of the rain.')
add('sleep-anchor', 'I pay for a bunk at the Anchor boarding house and sleep through the dark hours.')
add('morning', 'I wash my face in the yard pump and walk back to Cordwainer Street for opening time.')
add('overnight', 'I ask Ivelle "Anything happen overnight? The street was loud past midnight."')
add('knife-ask', 'I ask to see the cheapest decent knife in the case, and what she wants for it.')
add('knife-bargain', 'I offer her two thirds of her price, coin on the counter now.')
add('warn-her', 'I tell Ivelle quietly "The man with the drawing was at the chandler\'s next door this morning. He\'s watching your shop."')
add('offer-tail', 'I offer "For one silver I\'ll follow the man with the drawing all afternoon and tell you where he sleeps."')
add('tail', 'I shadow the man with the drawing through the quarter, half a street back, never looking straight at him.')
add('report', 'At close of business I tell Ivelle where the man sleeps, what tavern he drinks in, and who comes to meet him.')
add('dark-quay', 'After dark I take the long way home along the quiet side of the quay, hands in my pockets.')
add('ooc', '((does Glassvale have a city watch I could report a robbery to, or is it all private muscle?))')
add('copy-work', 'I take copying and shelf work at the chandler\'s for three days running, for whatever he pays daily.')
add('back-fourth', 'On the fourth morning I stop by The Gilded Beak with my pay sewn into my hem.')
add('memory-10', 'I ask Ivelle "Did that captain from pier four ever come asking about the mirror?"')
add('secret-spread', 'I ask the chandler next door, casual, while he counts stock "Does the pawnshop lady have trouble with collectors? Someone said debt men came round."')
add('hire-me', 'I offer Ivelle "Take me on for the season. I can run, watch, count, and keep my mouth shut. A roof and two silver a week."')
add('wait-answer', 'While she thinks it over I straighten the shelf of opera glasses and wait, not pushing.')
add('crown-push', 'At closing I say it plainly "The man\'s drawing shows the Winter Crown. I know what\'s sewn into the theater cloak in your back room, Ivelle."')
add('back-off', 'I back toward the door with my hands open, palms out, saying nothing.')
add('do-as-told', 'I do exactly what she tells me to do, and I do not argue.')
add('lift-letter', 'That night I let myself into the drawing man\'s room while he sleeps, lift the letter in his coat, and leave everything else untouched.')
add('deliver-letter', 'I put the lifted letter on Ivelle\'s counter in the morning without a word and step back.')
add('give-money', 'I push two silver across the counter to her, for the roof over my head, and slide them flat.')
add('academy-visit', 'I walk to the square and stand a while looking at the old Fence of Sails building, the boarded windows and the seized notices.')
add('what-it-takes', 'I ask Ivelle straight "What would it take, to the coin, to buy the academy back from the creditors?"')
add('final-night', 'I bed down in the shop\'s back room like she allows now, and sleep light.')

let fate = null
for (const step of seq) {
  const r = await T(step.label, step.text)
  if (step.label === 'dark-quay') await editTest()
  if (step.label === 'warn-her') await choicesPeek()
  if (step.label === 'ooc') dump('s2-dump-mid', chatId)
  if (step.label === 'memory-10') dump('s2-dump-memory', chatId)
  if (r === 'dead') { fate = step.label; break }
}
dump('s2-dump-final', chatId)
console.log('S2 DONE, chatId', chatId, fate ? 'died at ' + fate : '')
process.exit(0)
