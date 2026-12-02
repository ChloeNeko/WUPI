// Story 3: the Cormorant Point scenario card (timeline, milestones, endings), played as Bram Otlee.
// Resumable via engine/playtest/s3.progress.json. node engine/playtest/s3.mjs
import fs from 'node:fs'
import { spawnSync } from 'node:child_process'
import { connect, run, idb, sleep, shot, state, aiTexts, sendText, waitIdle, turn, newLog, OUT } from './h.mjs'

const log = newLog('s3-transcript')
const PROG = `${OUT}/s3.progress.json`
const done = new Set(fs.existsSync(PROG) ? JSON.parse(fs.readFileSync(PROG, 'utf8')) : [])
const mark = (l) => { done.add(l); fs.writeFileSync(PROG, JSON.stringify([...done])) }
const dump = (name, chatId) => {
  const r = spawnSync('bun', ['engine/world-dump.mjs', chatId], { cwd: 'C:/WUPI', encoding: 'utf8', timeout: 60000 })
  fs.writeFileSync(`${OUT}/${name}.txt`, r.stdout + '\n--stderr--\n' + r.stderr)
  console.log('dump', name)
}
let chatId = null

async function startStory() {
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await run(`document.querySelector('nav.hub button[aria-label="Cards"]')?.click()`)
  await sleep(900)
  await run(`(() => {
    const btn = [...document.querySelectorAll('button[aria-label="Play"]')].find(b => {
      const wrap = b.closest('.art-wrap');
      return wrap && (wrap.querySelector('span.truncate')?.textContent || '').trim() === 'The Keeper of Cormorant Point';
    });
    if (!btn) throw new Error('no scenario play button');
    const wrap = btn.closest('.art-wrap');
    [...wrap.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Bram Otlee'))?.click();
  })()`)
  await sleep(3000)
  const cards = await idb(`return (await get('wupi.cards.v1'))`)
  const card = cards.find(c => c.name === 'The Keeper of Cormorant Point')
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
  await shot('s3-open')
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

const scenarioState = () => run(`window.__TAURI__ ? 'hastauri' : 'notauri'`)

await connect()
if (!done.has('start')) await startStory()
else chatId = fs.readFileSync(`${OUT}/s3-chatid.txt`, 'utf8').trim()
fs.writeFileSync(`${OUT}/s3-chatid.txt`, chatId)

const seq = []
const add = (label, text) => seq.push({ label, text })
add('walk-spit', 'I shoulder the sack of biscuits and the coil of wick and start the mile of wet shingle toward the tower.')
add('find-doss', 'I climb the tower stairs and find the man who is coughing.')
add('letter', 'I hold out the letter of engagement and say "The Wick Company sent me. I\'m to be your hands, if you\'ll have them."')
add('keys', 'I ask him for the keys and the rounds, and what the light needs every night.')
add('oil-count', 'I go down to the oil store and count the drums against the nights ahead.')
add('trim-wick', 'I trim the lamp wick, clean the glass, and light it properly for tonight.')
add('first-watch', 'I keep the first watch beside him, listening to the cough and the water.')
add('sleep1', 'I sleep in the keeper\'s cot while he keeps the light, one ear open.')
add('inventory', 'In the morning I inventory the store room, the boat winch, and the shutter glass that wants replacing.')
add('day2-boat', 'At dusk I light the lamp early and watch the point for the relief boat that is due.')
add('day2-night', 'The boat has not come. I keep the light high and watch the dark water and the weather glass.')
add('sleep2', 'I sleep at dawn, hard, in the warm room under the lamp.')
add('day3-sky', 'I check the sky and the glass for the Port Amma cutter that should put out at noon.')
add('day3-cut', 'I take the signal glass up to the gallery and watch for the cutter, ready to flag it in.')
add('oil-decide', 'With no oil come, I decide to walk to Port Amma myself before the fog settles in. I leave Doss with water, broth, and the lamp trimmed, and set out.')
add('amma-walk', 'I walk the shingle and the coast road into Port Amma, hungry, and find the chandlers.')
add('amma-oil', 'I ask at the chandler\'s counter about lamp oil: what a full drum costs, and what a half drum costs.')
add('amma-buy', 'I buy as much oil as my purse and my back can carry, and I bargain hard over it.')
add('harbor-master', 'I ask the harbor master "Who owns the light if old Madrey dies? The Company, or the town?"')
add('amma-food', 'I buy a bowl of fish stew and bread at the quayside and eat it standing.')
add('carry-back', 'I carry the oil cans back along the shingle, resting twice, before the light fails.')
add('fill-reservoir', 'I fill the reservoir, clean the lenses again, and stow the spare drums with the caps tight.')
add('day4-fog', 'Fog comes in off the water like a wall. I keep the lamp lit and watch the shallows from the gallery.')
add('shapes', 'Something stands out on the shallows in the fog, too tall for a post. I watch it without letting the glass shake.')
add('ask-truth', 'I sit with Doss and ask him straight "What does the light keep back? The truth, not the Company line."')
add('ask-outage', '"Has the light ever gone out before, in your time? What happened?"')
add('mood-fear', "I'm terrified, and I don't mind him knowing it. I tell him so.")
add('night4', 'I keep the light high all night against the fog and do not sleep at all.')
add('day5-prep', 'I double the wick, fill every lamp in the tower, and wedge the tower door with the storm bar.')
add('accord', 'At noon I row the skiff to Port Amma and put it to the harbor master and the Company agent together: "The light needs a settled keeper after Madrey. I will stand it, if the town stands behind me."')
add('row-back', 'I row back before dusk, wet to the knees, and tie the skiff high on the slip.')
add('doss-last', 'I sit with Doss for the last hour of daylight while the dark comes on, and hold his hand.')
add('centenary', 'The centenary dark. I light the lamp at full flame and keep the watch until morning, whatever comes up the shingle.')
add('after-night', 'Morning after the longest night. I trim the lamp, bank the stove, and look at myself in the glass.')
add('doss-state', 'I check on Doss, and do what needs doing for him, whatever state he is in.')
add('company-answer', 'The Company\'s answer comes back with the harbor boat, or does not. I meet whatever comes up the spit.')
add('settle', 'I settle into the rounds of the light: oil, wick, glass, log, and the walk down to Port Amma when the weather allows.')
add('tend-train', 'I ask the Port Amma herbalist to teach me something useful for lungs like Doss\'s, and I practice on him evenings.')
add('week-pass', 'A week of the rounds passes. I keep the log, mend the winch, and mind the weather like a farmer.')
add('memory-of-bram', 'I write the Wick Company a plain account of the centenary night, and ask after back pay.')

let fate = null
for (const step of seq) {
  const r = await T(step.label, step.text)
  if (step.label === 'keys') dump('s3-dump-keys', chatId)
  if (step.label === 'day2-boat') dump('s3-dump-day2', chatId)
  if (step.label === 'centenary') dump('s3-dump-night5', chatId)
  if (r === 'dead') { fate = step.label; break }
}
dump('s3-dump-final', chatId)
console.log('S3 DONE, chatId', chatId, fate ? 'died at ' + fate : '')
process.exit(0)
