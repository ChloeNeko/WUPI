// Round 4 Phase D4: ask WUPI the cat how to make the story more / less explicit. node r4/phase-d4.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, clickOnce, tryClick, newLog, OUT } from './h4.mjs'

const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const ck = async (label, obj) => { log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 500)) }
await connect()

// the story must still be open (play screen) for the assistant overlay; the cat is on all screens
await tryClick(`document.querySelector('.cat-dock button[aria-label="WUPI Assistant"]') || document.querySelector('button[aria-label="WUPI Assistant"]')`, 'open WUPI cat')
await sleep(1500)
await shot('r4-wupi-open')

async function ask(text, tag) {
  const has = await run(`!!document.querySelector('section[aria-label="WUPI Assistant"] textarea')`)
  if (!has) { console.log('no wupi textarea'); return }
  await run(`(() => {
    const ta = document.querySelector('section[aria-label="WUPI Assistant"] textarea');
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    set.call(ta, ${JSON.stringify(text)});
    ta.dispatchEvent(new Event('input', { bubbles: true }));
  })()`)
  await sleep(400)
  await clickOnce(`document.querySelector('section[aria-label="WUPI Assistant"] button[aria-label="Send"]')`, 'send WUPI ' + tag)
  let answer = ''
  for (let i = 0; i < 120; i++) {
    await sleep(2500)
    answer = await run(`(() => { const s = document.querySelector('section[aria-label="WUPI Assistant"]'); return s ? s.innerText : '' })()`) ?? ''
    const stop = await run(`!!document.querySelector('section[aria-label="WUPI Assistant"] button[aria-label="Stop"]')`)
    if (!stop && answer.length > 120) break
  }
  await sleep(2000)
  await ck('WUPI-' + tag, { question: text, panel: answer.slice(0, 1400) })
  await shot('r4-wupi-' + tag)
}

await ask("How do I make the story's romance and sex scenes more explicit?", 'more-explicit')
await ask("And how do I make them less explicit, softer and more fade to black?", 'less-explicit')

// close the panel
await tryClick(`document.querySelector('section[aria-label="WUPI Assistant"] button[aria-label="Close"]')`, 'close WUPI')
console.log('PHASE D4 DONE')
process.exit(0)
