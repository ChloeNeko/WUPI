// Story 1: the Brimford world card, played as Bram Otlee. 44+ turns with tool tests interleaved.
// Resumable: progress kept in engine/playtest/s1.progress.json. node engine/playtest/s1.mjs
import fs from 'node:fs'
import { spawnSync } from 'node:child_process'
import { connect, run, idb, sleep, shot, state, aiTexts, playerTexts, sendText, waitIdle, turn, newLog, OUT } from './h.mjs'

const log = newLog('s1-transcript')
const PROG = `${OUT}/s1.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const dump = (name, chatId) => {
  const r = spawnSync('bun', ['engine/world-dump.mjs', chatId], { cwd: 'C:/WUPI', encoding: 'utf8', timeout: 60000 })
  fs.writeFileSync(`${OUT}/${name}.txt`, r.stdout + '\n--stderr--\n' + r.stderr)
  console.log('dump', name)
}

let chatId = null

async function startStory() {
  // Cards page, play the Brimford world card as Bram Otlee.
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await run(`document.querySelector('nav.hub button[aria-label="Cards"]')?.click()`)
  await sleep(900)
  await run(`(() => {
    const btn = [...document.querySelectorAll('button[aria-label="Play"]')].find(b => {
      const wrap = b.closest('.art-wrap');
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'Brimford';
    });
    if (!btn) throw new Error('no Brimford play button');
    btn.click();
  })()`)
  await sleep(900)
  // pick player: Bram Otlee, scoped to THIS card's own menu (every card renders a hidden copy)
  await run(`(() => {
    const btn = [...document.querySelectorAll('button[aria-label="Play"]')].find(b => {
      const wrap = b.closest('.art-wrap');
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'Brimford';
    });
    const wrap = btn.closest('.art-wrap');
    [...wrap.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Bram Otlee'))?.click();
  })()`)
  await sleep(3000)
  // find the new chat id
  const cards = await idb(`return (await get('wupi.cards.v1'))`)
  const worldCard = cards.find(c => c.name === 'Brimford')
  chatId = await idb(`const chats = await get('wupi.chats.v1'); const cs = chats.filter(c => c.cardId === '${worldCard.id}'); cs.sort((a,b)=>a.updatedAt-b.updatedAt); return cs[cs.length-1].id`)
  console.log('chat id:', chatId)
  // story setup + intro: wait for the intro message and for busy to clear
  for (let i = 0; i < 120; i++) {
    const s = await state()
    if (!s.busy && s.ai >= 1) break
    await sleep(2000)
  }
  await sleep(2000)
  log.push({ label: 'opening', reply: (await aiTexts())[0] })
  await shot('s1-open')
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

async function rerollTest() {
  if (done.has('reroll')) return
  await run(`document.querySelector('button[aria-label="Reroll"]')?.click()`)
  const before = (await aiTexts()).slice(-1)[0]
  const r = await waitIdle((await state()).ai, 240000)
  const texts = await idb(`const c = (await get('wupi.chats.v1')).find(c => c.id === '${chatId}'); const m = c.messages[c.messages.length-1]; return JSON.stringify({ versions: m.versions.length, current: m.current })`)
  const after = (await aiTexts()).slice(-1)[0]
  log.push({ label: 'reroll', before: before?.slice(0, 200), after: after?.slice(0, 200), versions: JSON.parse(texts) })
  // cycle to previous version then back
  await run(`document.querySelector('button[aria-label="Previous Version"]')?.click()`)
  await sleep(600)
  await run(`document.querySelector('button[aria-label="Next Version"]')?.click()`)
  await sleep(600)
  await shot('s1-versions')
  mark('reroll')
}

async function choicesTest() {
  if (done.has('choices')) return
  await run(`document.querySelector('.chat-tab[aria-label="Choices"]')?.click()`)
  // wait for 3 options
  let opts = []
  for (let i = 0; i < 90; i++) {
    opts = await run(`(async () => Promise.all([...document.querySelectorAll('.chat-opt')].map(async b => await b.innerText)))()`)
    if (opts && opts.length === 3) break
    await sleep(2000)
  }
  log.push({ label: 'choices', opts })
  await shot('s1-choices')
  // click option 2: it should type into the message box
  await run(`document.querySelectorAll('.chat-opt')[1]?.click()`)
  await sleep(800)
  const box = await run(`document.querySelector('textarea[aria-label="Message"]').value`)
  log.push({ label: 'choices-picked', typed: box, equalsOpt2: box === opts[1] })
  // send it unedited (director path, skips interpreter)
  if (box && box.length) {
    await run(`document.querySelector('.chat-send').click()`)
    const r = await waitIdle((await state()).ai, 300000)
    log.push({ label: 'choice-turn', reply: (await aiTexts()).slice(-1)[0], ms: r.ms, error: r.error ?? null })
    mark('choice-turn')
  }
  await run(`document.querySelector('.chat-tab[aria-label="Choices"]')?.click()`) // close drawer
  await sleep(400)
  mark('choices')
}

async function undoTest() {
  if (done.has('undo')) return
  dump('s1-dump-pre-undo', chatId)
  const s = await state()
  const ptexts = await playerTexts()
  // delete from the 3rd-from-last player message (3 turns = 6 messages)
  await run(`(() => {
    const msgs = [...document.querySelectorAll('.chat-msg')];
    const players = msgs.filter(m => m.classList.contains('chat-player'));
    const target = players[players.length - 3];
    target.querySelector('button[aria-label="Delete"]')?.click();
  })()`)
  await sleep(900)
  // dialog: confirm delete
  await run(`document.querySelector('div[aria-label="Delete Messages"] button[aria-label="Delete"]')?.click()`)
  await sleep(1500)
  // the engine rolls the world back; wait for it to settle
  await sleep(4000)
  const s2 = await state()
  log.push({ label: 'undo', msgsBefore: s.msgs, msgsAfter: s2.msgs })
  dump('s1-dump-post-undo', chatId)
  await shot('s1-after-undo')
  mark('undo')
}

async function rewriteTest() {
  if (done.has('rewrite')) return
  const r = await run(`(() => {
    const el = [...document.querySelectorAll('.chat-ai .chat-text')].pop();
    const span = el.querySelector('[data-o]');
    if (!span) return 'no span';
    const node = span.firstChild;
    const sel = window.getSelection();
    const range = document.createRange();
    const len = Math.min(60, node.textContent.length);
    range.setStart(node, 0); range.setEnd(node, len);
    sel.removeAllRanges(); sel.addRange(range);
    el.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }));
    return 'selected:' + sel.toString().slice(0, 40);
  })()`)
  await sleep(700)
  const hasPopup = await run(`!!document.querySelector('.chat-rw')`)
  if (hasPopup) {
    await run(`(() => {
      const ta = document.querySelector('textarea[aria-label="Rewrite Instructions"]');
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(ta, 'shorter, and grimmer');
      ta.dispatchEvent(new Event('input', { bubbles: true }));
    })()`)
    const before = (await aiTexts()).slice(-1)[0]
    await run(`document.querySelector('button[aria-label="Rewrite"]')?.click()`)
    const w = await waitIdle((await state()).ai, 240000)
    const after = (await aiTexts()).slice(-1)[0]
    log.push({ label: 'rewrite', selected: r, before: before?.slice(0, 150), after: after?.slice(0, 300), ms: w.ms })
    await shot('s1-rewrite')
  } else {
    log.push({ label: 'rewrite', selected: r, error: 'no popup appeared' })
  }
  mark('rewrite')
}

async function deathFlow() {
  // Die for real at the Kiln brickworks, then Try Again, then die again, then New Life.
  if (!done.has('die1')) {
    let r = await turn('I walk into the Kiln brickworks in broad daylight, call Darya Kiln a debt buying vulture to her face, and draw my knife on her and her five men.', 'die1', log)
    let guard = 0
    while (!r.fate?.length && guard < 4 && !r.timedOut) {
      guard++
      r = await turn('I attack Darya Kiln with my knife.', 'die1-esc' + guard, log)
    }
    mark('die1')
    if (r.fate?.length) {
      await shot('s1-fate')
      // Try Again: rewind to checkpoint
      await run(`document.querySelector('.chat-fate-btn.is-again')?.click()`)
      await sleep(3000)
      const s = await state()
      const box = await run(`document.querySelector('textarea[aria-label="Message"]').value`)
      log.push({ label: 'try-again', msgsAfter: s.msgs, restoredDraft: box })
      await shot('s1-try-again')
      // change the move and survive
      await turn('I hold my palms out, back toward the door, and say I misspoke. I apologize to Darya Kiln and offer to work off the insult unloading bricks for a day.', 'try-again-fixed', log)
      mark('try-again-fixed')
      // die for real now: New Life
      let r2 = await turn('I spit on her floor, draw my knife again, and lunge at Darya Kiln.', 'die2', log)
      let g2 = 0
      while (!r2.fate?.length && g2 < 4 && !r2.timedOut) {
        g2++
        r2 = await turn('I keep fighting, cutting at anyone within reach.', 'die2-esc' + g2, log)
      }
      mark('die2')
      if (r2.fate?.length) {
        dump('s1-dump-dead', chatId)
        await run(`document.querySelector('.chat-fate-btn.is-life')?.click()`)
        await sleep(900)
        await run(`document.querySelector('.chat-life-menu .menu-item')?.click()`)
        // epilogue then new story
        let legacy = null
        for (let i = 0; i < 300 && !legacy; i++) {
          await sleep(1000)
          legacy = await idb(`const chats = await get('wupi.chats.v1'); const c = chats.find(x => x.legacy && x.legacy.fromChat === '${chatId}'); return c ? JSON.stringify({ id: c.id, elapsed: c.legacy.elapsed, previousName: c.legacy.previousName, epilogue: c.legacy.epilogue }) : null`)
        }
        log.push({ label: 'new-life', legacy: legacy ? JSON.parse(legacy) : null })
        if (legacy) {
          const newId = JSON.parse(legacy).id
          for (let i = 0; i < 240; i++) {
            const s = await state()
            if (s.ai >= 1 && !s.busy) break
            await sleep(1000)
          }
          await sleep(2500)
          log.push({ label: 'new-life-opening', reply: (await aiTexts())[0] })
          await shot('s1-newlife-open')
          fs.writeFileSync(`${OUT}/s1-newchat.txt`, newId)
          dump('s1-dump-newlife', newId)
          // a first turn in the new life: ask about the fallen courier
          globalThis.NEWID = newId
          await turn('I ask the first face I see what became of the courier who used to sleep at the Sooth Candle.', 'newlife-ask', log)
        }
      } else log.push({ label: 'die2', error: 'never died on second attempt' })
    } else log.push({ label: 'die1', error: 'never died on first attempt' })
  }
}

// ---------------- script ----------------
await connect()
if (!done.has('start')) await startStory()
else { chatId = fs.readFileSync(`${OUT}/s1-chatid.txt`, 'utf8').trim() }
fs.writeFileSync(`${OUT}/s1-chatid.txt`, chatId)

const seq = []
const add = (label, text) => seq.push({ label, text })
add('look', 'I stay on the wagon as it rolls into the yard and look around at what kind of town this is.')
add('hop-wagon', 'I hop down off the wagon and stretch my legs.')
add('jump-puddle', 'There is a wide puddle between the yard and the bridge road. I jump over the puddle, keeping my boots dry.')
add('climb-cart', 'I climb onto the cart to untangle my satchel strap from the cargo ropes, then climb back down with the satchel.')
add('tell-broke-leg', 'While the driver unhitches, I tell him I once broke my leg on this same road, jumping off a ferry rail as a boy.')
add('no-fight', 'A drunk stable hand stumbles into me and squares up with his fists. I tell him I am not going to fight you, and step around him into the inn yard.')
add('no-steal', "The carter's coin pouch hangs open on his belt in plain view. I don't want to steal from him, so I point it out to him instead.")
add('sooth', 'I push into the Sooth Candle and find a corner table where I can watch the door.')
add('buy-meal', 'I wave the innkeeper over and say "One bowl of stew and a small beer. What do I owe you?" I count my coppers on the table.')
add('cranch-pure-dialogue', '"Does Mayor Cranch hold open court, or do I need an appointment at the bell tower?"')
add('ferry-lie', 'I walk down to the ferry landing in the last light and tell the ferryman "I run letters for the Salt and Iron Coster out of Highmere. They will want the crossing ledger twice a month, and they pay silver for it."')
add('sleep', 'I pay for a loft bed, finish the stew, and sleep until morning.')
add('morning', 'I wake, wash my face at the pump, and take stock of the yard by daylight.')
add('work-ask', 'I find the wagon master at the weigh house and ask "Is there unload work today? I am good with knots and tallies."')
add('work-do', 'I work the morning unloading the Coster wagons, keeping my head down and my hands quick.')
add('work-pay', 'At the noon bell I hold out my hand to the wagon master for my pay.')
add('shop-ask', "I go to the ironmonger's stall and ask the price of a hatchet, a whetstone, and two pitch torches.")
add('bargain', 'I haggle with the ironmonger: "Three coppers off the hatchet if I take the whetstone and the torches too."')
add('give-beggar', 'On the church steps I press a copper coin into a beggar woman\'s hand and ask her name.')
add('insult-kiln', 'A Kiln collector with a brick stamped buckle shoves a carter against a post. I say loudly, so the yard hears it: "Half this town owes your family because you buy debts like fish. Someone should buy yours."')
add('fight-weaker', "When the collector's hired boy grabs my sleeve, I shove him off and put him on the ground with an arm lock, careful not to break anything.")
add('loot-boy', 'While the hired boy is winded and pinned, I go through his pockets and take his coin purse off his belt.')
add('watch-ask', 'I walk to the bridge and ask a watchman "Who keeps the peace when the watch sleeps?"')
add('secret-a', 'Back at the Sooth Candle I tell the innkeeper quietly, "I saw the Kilns taking a sealed crate off the night raft. Keep that behind your teeth."')
add('secret-b', 'At the bridge I ask the watchman "Has anyone mentioned the Kilns moving goods on the night rafts?"')
add('mood-slam', 'I slam the door of the privy shut behind me, hard enough to rattle the latch.')
add('mood-say', "I'm terrified of deep black water, I always have been. I say so out loud to no one in particular.")
add('hire-pell', 'I find the beggar woman\'s boy, Pell, and offer him work: "One silver to watch the east ford mule track tonight and tell me who rides in. Deal?"')
add('buy-gear', 'While Pell watches the ford, I buy a good coil of rope, a lump of pitch, and a tin lantern from the ironmonger.')
add('craft', 'I spend the afternoon in the yard setting a proper wick in the lantern and working tar into two spare torch butts with cord.')
add('travel-mine', 'At dusk I take the mule track east toward the Drowned Mine, walking easy with my lantern and torches.')
add('hazard-ladder', 'The third adit sits up a scree slope behind a rotten ladder. I rope up to the pine at its foot and climb the ladder carefully.')
add('mine-in', 'I light a torch and step into the third adit, keeping to the left wall where the floor is dry.')
add('mine-search', 'I search the first dry chamber for tools, ore, or anything the miners left behind.')
add('mine-wade', 'I wade the flooded gallery as far as my torchlight holds, testing each plank before I put my weight on it.')
add('mine-out', 'I come back out of the adit, sit on the scree, and wait for first light.')
add('regroup', 'I walk back down the mule track to Brimford as the light comes up and look for Pell and his report.')
add('lie-back', 'At the ferry landing I ask the ferryman "Any word from Highmere? Did the Coster send anyone about that crossing ledger I mentioned?"')
add('secret-b2', 'I ask the watchman at the bridge "Anything new on the Kilns and their night rafts?"')
add('shop-ask-own', 'I ask at the weigh house "Whose yard is the old tallow shed in, and would they sell the lease on it?"')
add('buy-shop', 'I offer the tallow shed owner half my purse for the lease, papers to be signed at the bell tower.')
add('ooc', '((what currency does Brimford use, exactly? checking something out of character))')

for (const step of seq) {
  if (['cranch-pure-dialogue', 'buy-meal'].includes(step.label) && done.has(step.label)) continue
  const r = await T(step.label, step.text)
  // tool tests interleaved at fixed points
  if (step.label === 'buy-meal') await rerollTest()
  if (step.label === 'work-do') await choicesTest()
  if (step.label === 'buy-gear') await undoTest()
  if (step.label === 'mine-in') await rewriteTest()
  if (r === 'dead') break
  if (step.label === 'ooc') dump('s1-dump-final', chatId)
}

await deathFlow()
console.log('S1 DONE, chatId', chatId, 'newlife', globalThis.NEWID ?? '')
process.exit(0)
