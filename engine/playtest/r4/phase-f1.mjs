// Round 4 Phase F1: the "shorter" rewrite, done right (select, fill box IMMEDIATELY, submit).
// node r4/phase-f1.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, aiTexts, clickOnce, newLog, OUT, devLines, waitIdle } from './h4.mjs'

const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const ck = async (label, obj) => { log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 500)) }
await connect()

// one combined in-page step: select, wait a tick, fill the box, submit (no screenshots between)
const res = await run(`(async () => {
  const el = [...document.querySelectorAll('.chat-msg.chat-ai:not([aria-label]) .chat-text')].pop();
  if (!el) return { step: 'no text' };
  const spans = [...el.querySelectorAll('[data-o]')].filter(sp => sp.firstChild && sp.firstChild.textContent && sp.firstChild.textContent.length > 30);
  if (!spans.length) return { step: 'no span', spans: el.querySelectorAll('[data-o]').length };
  const node = spans[0].firstChild;
  const s = window.getSelection();
  const range = document.createRange();
  range.setStart(node, 0); range.setEnd(node, Math.min(120, node.textContent.length));
  s.removeAllRanges(); s.addRange(range);
  el.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }));
  await new Promise(r => setTimeout(r, 600));
  const popup = document.querySelector('.chat-rw');
  if (!popup) return { step: 'no popup', selLen: s.toString().length };
  const ta = popup.querySelector('textarea');
  if (!ta) return { step: 'no box', selLen: s.toString().length };
  const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
  set.call(ta, 'shorter');
  ta.dispatchEvent(new Event('input', { bubbles: true }));
  await new Promise(r => setTimeout(r, 400));
  const go = popup.querySelector('button[aria-label="Rewrite"]');
  if (!go) return { step: 'no go', selLen: s.toString().length };
  go.click();
  return { step: 'submitted', selLen: s.toString().length };
})()`)
console.log('rewrite step:', JSON.stringify(res))

let quiet = 0
for (let i = 0; i < 150; i++) { const dots = await run(`!!document.querySelector('.chat-dots')`); if (!dots) { quiet += 2; if (quiet >= 10) break } else quiet = 0; await sleep(2000) }
const after = (await aiTexts()).slice(-1)[0] || ''
await sleep(2000)
await ck('F1-shorter', { res, afterLen: after.length, afterHead: after.slice(0, 250), engine: devLines().slice(-4) })
await shot('r4-f1-shorter-after')
console.log('PHASE F1 DONE')
process.exit(0)
