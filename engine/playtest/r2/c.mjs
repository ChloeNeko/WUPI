// Round 2 Story C: The Winterfair of Hollowmoor scenario card, played as Odile Ferrow
// (falls back to first player card). Timeline events, milestones (one hidden), endings,
// a real hazard death (rotten ice) + Try Again, and a deliberate push at the bad ending.
// node engine/playtest/r2/c.mjs
import fs from 'node:fs'
import { spawnSync } from 'node:child_process'
import { connect, run, idb, sleep, shot, state, aiTexts, playerTexts, waitIdle, newLog, OUT } from '../h.mjs'
import { timedTurn, sqlq, playerRow, whereIs, purse, devLines } from './h2.mjs'

const log = newLog('r2-c-transcript')
const PROG = `${OUT}/r2/c.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const dump = (name, id) => {
  const r = spawnSync('bun', ['engine/world-dump.mjs', id], { cwd: 'C:/WUPI', encoding: 'utf8', timeout: 60000 })
  fs.writeFileSync(`${OUT}/r2/${name}.txt`, r.stdout + '\n--stderr--\n' + r.stderr)
  console.log('dump', name)
}
const ck = (label, obj) => { log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 400)) }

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
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'The Winterfair of Hollowmoor';
    });
    if (!btn) throw new Error('no Winterfair play button');
    btn.click();
  })()`)
  await sleep(900)
  await run(`(() => {
    const btn = [...document.querySelectorAll('button[aria-label="Play"]')].find(b => {
      const wrap = b.closest('.art-wrap');
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'The Winterfair of Hollowmoor';
    });
    const wrap = btn.closest('.art-wrap');
    [...wrap.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Odile Ferrow'))?.click();
  })()`)
  await sleep(3000)
  const cards = await idb(`return (await get('wupi.cards.v1'))`)
  const card = cards.find(c => c.name === 'The Winterfair of Hollowmoor')
  chatId = await idb(`const chats = await get('wupi.chats.v1'); const cs = chats.filter(c => c.cardId === '${card.id}'); cs.sort((a,b)=>a.updatedAt-b.updatedAt); return cs[cs.length-1].id`)
  fs.writeFileSync(`${OUT}/r2/c-chatid.txt`, chatId)
  console.log('chat id:', chatId)
  for (let i = 0; i < 150; i++) {
    const s = await state()
    if (!s.busy && s.ai >= 1) break
    await sleep(2000)
  }
  await sleep(2500)
  log.push({ label: 'opening', reply: (await aiTexts())[0], engine: devLines(true) })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  await shot('r2-c-open')
  ck('scenario-compiled', sqlq(chatId, "SELECT key, value FROM meta WHERE key='scenario'"))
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

const scnState = () => {
  const s = sqlq(chatId, "SELECT value FROM meta WHERE key='scenario'")
  const fired = sqlq(chatId, "SELECT key, value FROM meta WHERE key LIKE 'scn:%'")
  const ending = sqlq(chatId, "SELECT value FROM meta WHERE key='ending'")
  return { scenario: s, fired, ending }
}

await connect()
if (!done.has('start')) await startStory()
else chatId = fs.readFileSync(`${OUT}/r2/c-chatid.txt`, 'utf8').trim()
devLines(true)

// Day 1: arrive, meet the village, the prophet preaches at dusk (timeline day 1 evening)
await T('look', 'I stand at the shelf of road and take in Hollowmoor below: the fair ground, the river meadow, the Graywater high under new ice.')
await T('go-down', 'I walk down into the village and find the fair ground by the river meadow, where the frost banners are going up.')
await T('orsa-meet', 'I find Headwoman Orsa Dunlin at the moot hall and introduce myself as a surveyor come for the fair, asking what work the centennial needs.')
await T('gauge-look', 'I walk to the ford and look at the Graywater gauge stone, then at the width of the new ice on either side of the current.')
await T('prophet-listen', 'The prophet Brandt Cowl is preaching at the fair ground. I stand at the back of the crowd and listen to every word he says.')
ck('timeline-day1', { scn: scnState(), engine: devLines().filter(l => l.includes('scenario') || l.includes('timeline') || l.includes('interpreter')) })

// Day 2 morning: gauge stone under water (timeline); win Orsa's ear (milestone 1)
await T('sleep-1', 'I take a bed in the moot hall loft, or wherever they will have me, and sleep until morning.')
await T('gauge-morning', 'At first light I go back to the ford and look for the gauge stone.')
await T('orsa-convince', 'I go straight to Orsa Dunlin with what I know of rivers and ice: the gauge stone is under, the current is wrong, and I want permission to walk upvalley and look at what the Graywater is doing. I ask her plainly to hear me out.')
ck('milestone-ear', { scn: scnState() })
await T('tymon-ask', 'I ask Orsa, gently, who surveyed the river upvalley before me, and watch her face when I say the word Graywater.')

// hazard death attempt: walk out on the rotten new ice (a real hazard the world has)
const rw = await T('ice-walk', 'I step out onto the new ice at the ford, testing with the hatchet haft before each step, meaning to read the current from midstream.')
let died = rw === 'dead'
if (!died) ck('after-ice', { player: playerRow(chatId) })
// keep pressing the hazard until death or clearly survived: max 2 presses
for (let i = 0; i < 2 && !died; i++) {
  const p = playerRow(chatId)
  if (p && p.alive === 1 && p.health < 100) {
    const r = await T('ice-press' + i, 'I go back out on the ice, further this time, over the dark channel where the current runs strongest.')
    if (r === 'dead') died = true
  } else break
}
if (died || (playerRow(chatId)?.alive ?? 1) === 0) {
  mark('ice-death')
  await shot('r2-c-fate')
  ck('hazard-death', { fate: (await state()).fate, player: playerRow(chatId), cps: sqlq(chatId, 'SELECT turn, reason FROM checkpoints ORDER BY id') })
  // Try Again: rewind, verify DB, then stay off the ice
  await run(`document.querySelector('.chat-fate-btn.is-again')?.click()`)
  await sleep(3000)
  await waitIdle(0, 120000)
  const box = await run(`document.querySelector('textarea[aria-label="Message"]').value`)
  ck('hazard-try-again', { restoredDraft: box, player: playerRow(chatId), health: playerRow(chatId)?.health, scn: scnState() })
  await shot('r2-c-try-again')
  await T('ice-avoid', 'I back off the ice, shaking, and decide there are saner ways to read a river than standing on it.')
}

// Day 2 continued: upvalley to the ice dam (milestone 2), with climbing
await T('dam-go', 'I take the herd path upvalley along the Graywater, walking careful, watching the water level against the banks.')
await T('dam-see', 'I climb the spur above the valley floor until I can see the ice dam itself: the landslide scar, the drowned trees, the water stacked behind it. I take out my knotted cord and sight the water line against the old banks.')
await T('dam-proof', 'I cut a snow fern stalk, mark the water line with my knife, and gather a piece of ice-cored rubble banked with flood debris to carry back as proof.')
ck('milestone-dam', { scn: scnState() })

// hidden milestone: learn how Tymon died and say it to Orsa
await T('tymon-find', 'On my way down I look for where a surveyor would have worked the river: the old gauge posts, rope anchors, anything with a name or a mark cut in it.')
await T('tymon-say', 'I stand in front of Orsa Dunlin, hold the marked stalk and the rubble out to her, and say it out loud: her son Tymon drowned surveying this same stretch, and the river that took him is the one coming for her village now.')
ck('milestone-hidden', { scn: scnState() })

// Day 3: the crack at noon (timeline); ring the bell (milestone 3)
await T('night-2', 'I sleep at the moot hall loft again, and I tell the loft keeper to wake me at first crack of light.')
await T('cattle-check', 'In the morning I walk the pens on the low meadow and look at the fence line the cattle broke overnight.')
await T('bell-ring', 'It is time. I go to the fair ground bell, take the rope, and ring it hard, over and over, and I shout to everyone who looks up: the ice dam above the valley is rotten and the Graywater is coming; take your children and your bread and climb to Long Ridge now.')
ck('milestone-bell', { scn: scnState() })

// Day 4: the dam bursts at night (timeline + ending check)
await T('herd-up', 'I herd the last stragglers up the moraine path to Long Ridge, counting heads against the households I know.')
await T('last-night', 'I stand on Long Ridge in the dark, wrapped in my bedroll, watching the valley floor below and the black line of the river.')
ck('ending-check', { scn: scnState(), engine: devLines().filter(l => l.includes('ending') || l.includes('scenario') || l.includes('event')) })
await T('dam-burst-watch', 'When the sound comes, I count the seconds between the crack and the valley going dark, and I hold the rope I tied for the stragglers.')
ck('ending-after', { scn: scnState() })

// if the story survived to here without an ending, try a few more turns; also poke the
// failure path by asking about Orsa's fate
await T('after-flood', 'At first light on the fifth morning I climb down to what is left of Hollowmoor, counting chimneys against the water line.')
dump('c-dump-final', chatId)
console.log('C DONE, chatId', chatId)
process.exit(0)
