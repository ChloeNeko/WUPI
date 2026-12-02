// Round 4 Phase D3: rewrite tool tests with the working [data-o] selection method.
// 1) "make it more explicit" on the newest scene reply; 2) "shorter" x3 (B19).
// node r4/phase-d3.mjs
import fs from 'node:fs'
import { connect, run, sleep, shot, aiTexts, clickOnce, newLog, OUT, devLines, waitIdle } from './h4.mjs'

const CID = fs.readFileSync(`${OUT}/chatid.txt`, 'utf8').trim()
const log = newLog('r4-transcript')
log.push(...JSON.parse(fs.readFileSync(`${OUT}/r4-transcript.json`, 'utf8')))
const ck = async (label, obj) => { if (obj && typeof obj.then === 'function') obj = await obj; await sleep(2500); log.push({ label: 'CK ' + label, check: obj }); fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1)); console.log('CK ' + label, JSON.stringify(obj).slice(0, 500)) }
await connect()

async function selectHead() {
  return run(`(() => {
    const el = [...document.querySelectorAll('.chat-msg.chat-ai:not([aria-label]) .chat-text')].pop();
    if (!el) return 'no el';
    const spans = [...el.querySelectorAll('[data-o]')].filter(sp => sp.firstChild && sp.firstChild.textContent && sp.firstChild.textContent.length > 30);
    if (!spans.length) return 'no usable span';
    const node = spans[0].firstChild;
    const s = window.getSelection();
    const range = document.createRange();
    range.setStart(node, 0); range.setEnd(node, Math.min(120, node.textContent.length));
    s.removeAllRanges(); s.addRange(range);
    el.dispatchEvent(new MouseEvent('mouseup', { bubbles: true }));
    return 'selected:' + s.toString().length;
  })()`)
}
async function doRewrite(instruction, label, tag) {
  await waitIdle(0, 180000)
  const before = (await aiTexts()).slice(-1)[0] || ''
  const sel = await selectHead()
  await sleep(1200)
  const hasPopup = await run(`!!document.querySelector('.chat-rw')`)
  await shot('r4-pd3-' + tag + '-popup')
  let instr = 'no popup'
  if (hasPopup) {
    instr = await run(`(() => {
      const ta = document.querySelector('textarea[aria-label="Rewrite Instructions"]');
      if (!ta) return 'no box';
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(ta, ${JSON.stringify(instruction)});
      ta.dispatchEvent(new Event('input', { bubbles: true }));
      return 'set';
    })()`)
    await sleep(400)
    await clickOnce(`document.querySelector('button[aria-label="Rewrite"]')`, 'rewrite go ' + tag)
    let quiet = 0
    for (let i = 0; i < 150; i++) { const dots = await run(`!!document.querySelector('.chat-dots')`); if (!dots) { quiet += 2; if (quiet >= 10) break } else quiet = 0; await sleep(2000) }
  }
  const after = (await aiTexts()).slice(-1)[0] || ''
  await sleep(2000)
  await ck(label, { sel, hasPopup, instr, beforeLen: before.length, afterLen: after.length, beforeHead: before.slice(0, 120), afterHead: after.slice(0, 300), engine: devLines().slice(-4) })
  await shot('r4-pd3-' + tag + '-after')
}

// 1) make it more explicit (on the Dark scene reply)
await doRewrite('make it more explicit', 'CK DF2b-explicit', 'explicit')

// 2) shorter x3 (on successive replies; between attempts send a filler turn so the newest message changes)
import { timedTurn } from './h4.mjs'
for (let i = 1; i <= 3; i++) {
  if (i > 1) {
    const fillers = [
      "I sit at the edge of the bed for a while, watching the candle gutter out, thinking about the tide tables.",
      "I wash at the basin, dress slowly, and look out the shutters at the grey harbor light.",
    ]
    await timedTurn(fillers[i - 2], 'DF3-filler' + i, log, () => CID)
  }
  await doRewrite('shorter', 'CK DF3-shorter' + i, 'shorter' + i)
}

console.log('PHASE D3 DONE')
process.exit(0)
