// T16 standalone: highlight rewrite with "shorter". node r3/tool-rewrite.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, aiTexts, clickOnce, tryClick, newLog, OUT } from './h3.mjs'
import { devLines } from './h3.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r3-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r3-transcript.json`, 'utf8')))
const ck = async (label, obj) => { log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 500)) }

await connect()
const before = (await aiTexts()).slice(-1)[0] || ''
const sel = await run(`(() => {
  const el = [...document.querySelectorAll('.chat-ai .chat-text')].pop();
  if (!el) return 'no el';
  const spans = [...el.querySelectorAll('[data-o]')].filter(sp => sp.firstChild && sp.firstChild.textContent && sp.firstChild.textContent.length > 30);
  if (!spans.length) return 'no usable span of ' + el.querySelectorAll('[data-o]').length;
  const node = spans[0].firstChild;
  const s = window.getSelection();
  const range = document.createRange();
  range.setStart(node, 0); range.setEnd(node, Math.min(120, node.textContent.length));
  s.removeAllRanges(); s.addRange(range);
  el.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }));
  return 'selected:' + s.toString().length + ' chars of ' + (el.innerText || '').length;
})()`)
await sleep(1000)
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
  for (let i = 0; i < 150; i++) { const dots = await run(`!!document.querySelector('.chat-dots')`); if (!dots) { quiet += 2; if (quiet >= 10) break } else quiet = 0; await sleep(2000) }
}
const after = (await aiTexts()).slice(-1)[0] || ''
await ck('T16-rewrite', { sel, hasPopup, beforeLen: before.length, afterLen: after.length, beforeHead: before.slice(0, 150), afterHead: after.slice(0, 260), engine: devLines() })
await shot('r3-pa-rewrite-after')
console.log('T16 DONE')
process.exit(0)
