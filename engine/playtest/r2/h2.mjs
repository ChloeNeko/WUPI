// Round 2 harness: wraps round 1's h.mjs with timing-aware turns (Send -> first word,
// Send -> done), automatic player-location capture after every turn, and read-only
// SQLite queries against a story save. import from r2 scripts.
import fs from 'node:fs'
import { spawnSync } from 'node:child_process'
import * as h from '../h.mjs'

export const { connect, run, idb, sleep, shot, state, aiTexts, playerTexts, sendText, waitIdle, newLog, OUT, SHOTS } = h

// Read-only query against a story save. Returns array of rows.
export function sqlq(chatId, sql) {
  const db = `${process.env.APPDATA}/wupi/saves/${chatId}.db`
  const r = spawnSync('bun', ['-e', `
    const { Database } = require('bun:sqlite');
    const db = new Database(process.argv[1], { readonly: true });
    console.log(JSON.stringify(db.query(process.argv[2]).all()));
  `, db, sql], { encoding: 'utf8', timeout: 30000 })
  if (r.status !== 0) return { error: (r.stderr || r.stdout).slice(0, 400) }
  try { return JSON.parse(r.stdout) } catch { return { error: r.stdout.slice(0, 400) } }
}

// The player entity row (kind='player').
export const playerRow = (chatId) => sqlq(chatId, "SELECT id, name, location_id, tier, health, alive, stamina FROM entities WHERE kind='player'")[0] ?? null
export const locName = (chatId, id) => id == null ? null : sqlq(chatId, 'SELECT id, name, kind, parent_id FROM locations WHERE id=' + id)[0] ?? null
export const purse = (chatId) => {
  const rows = sqlq(chatId, "SELECT l.id, l.amount, l.memo, l.turn FROM ledger l ORDER BY l.id")
  return rows
}
export const whereIs = (chatId) => {
  const p = playerRow(chatId)
  if (!p) return { error: 'no player row' }
  const l = locName(chatId, p.location_id)
  let chain = []
  let cur = l
  while (cur && chain.length < 6) { chain.push(cur.name + ' (#' + cur.id + ',' + cur.kind + ')'); cur = cur.parent_id ? locName(chatId, cur.parent_id) : null }
  return { player: p.name, health: p.health, alive: p.alive, loc: l ? l.name : null, chain: chain.join(' < ') }
}

const textLen = () => run(`(() => { const t = [...document.querySelectorAll('.chat-ai .chat-text')].pop(); return t ? t.innerText.length : 0 })()`)

// Tail of the [ai] console log since the last call, so each turn can carry its engine lines.
const DEVL = 'C:/WUPI/engine/playtest/dev2.log'
let logOff = 0
export function devLines(reset = false) {
  let size = 0
  try { size = fs.statSync(DEVL).size } catch { return [] }
  if (reset || size < logOff) logOff = 0
  const fd = fs.openSync(DEVL, 'r')
  const buf = Buffer.alloc(Math.max(0, size - logOff))
  fs.readSync(fd, buf, 0, buf.length, logOff)
  fs.closeSync(fd)
  logOff = size
  return buf.toString('utf8').split(/\r?\n/).filter((l) => l.includes('[ai]'))
}

// One turn with timing: tFirst = first time the new AI message had visible text,
// tDone = turn settled. Also captures the player's DB location after the turn.
const realLastText = () => run(`(() => { const t = [...document.querySelectorAll('.chat-msg.chat-ai:not([aria-label]) .chat-text')].pop(); return t ? t.innerText : '' })()`)

export async function timedTurn(text, label, log, chatIdOf) {
  await waitIdle(0, 180000)
  const before = await state()
  const want = before.ai + 1
  const wantP = before.player + 1
  const baseLen = ((await realLastText()) ?? '').length // last completed message before the turn
  const t0 = Date.now()
  await sendText(text)
  let sentOk = false
  for (let i = 0; i < 12; i++) {
    const s = await state()
    if (s.player >= wantP || s.fate?.length) { sentOk = true; break }
    await sleep(1500)
    if (i % 3 === 2) await sendText(text)
  }
  // in-page observer: timestamp every mutation of the real (non placeholder) AI texts
  await run(`(() => {
    window.__tTurn = { t0: performance.now(), events: [] }
    window.__tTurn.obs = new MutationObserver(() => {
      const msgs = [...document.querySelectorAll('.chat-msg.chat-ai:not([aria-label]) .chat-text')]
      const last = msgs[msgs.length - 1]
      const len = last ? last.innerText.length : 0
      const e = window.__tTurn.events
      if (e.length < 40) e.push({ t: Math.round(performance.now() - window.__tTurn.t0), n: msgs.length, len })
    })
    window.__tTurn.obs.observe(document.body, { childList: true, subtree: true, characterData: true })
  })()`)
  const r = await waitIdle(want, 330000)
  const evJson = await run(`(() => { try { window.__tTurn.obs.disconnect() } catch {} ; return JSON.stringify(window.__tTurn.events || []) })()`)
  let events = []
  try { events = JSON.parse(evJson || '[]') } catch {}
  // first word: first event where the message count grew and real text exists
  let tFirst = null
  for (const e of events) { if (e.n >= want && e.len > 4) { tFirst = e.t; break } }
  const ms = Date.now() - t0
  let reply = null
  if (!r.timedOut) {
    let a = '', b = null
    for (let i = 0; i < 8 && a !== b; i++) {
      if (b !== null) a = b
      b = (await aiTexts()).slice(-1)[0] ?? ''
      if (a !== b) await sleep(1500)
    }
    reply = b || null
  }
  let where = null
  if (chatIdOf) { try { where = whereIs(chatIdOf()) } catch {} }
  await sleep(3500) // let tracker/prewarm lines land
  const engine = devLines()
  log.push({ label, text, ms, tFirst, events: events.slice(0, 6), sentOk, reply, where, engine, error: r.error ?? null, fate: r.fate ?? null, timedOut: r.timedOut ?? false, at: new Date().toISOString() })
  fs.writeFileSync(`${OUT}/${log.file}.json`, JSON.stringify(log, null, 1))
  console.log(`[${label}] first=${tFirst == null ? '?' : (tFirst / 1000).toFixed(1)}s done=${(ms / 1000).toFixed(0)}s${r.timedOut ? ' TIMEOUT' : r.error ? ' ERROR:' + r.error : r.fate ? ' FATE:' + r.fate : ' @' + (where?.loc ?? where?.error ?? '?') + ' | ' + (reply || '').slice(0, 80).replace(/\n/g, ' ')}`)
  return { reply, ms, tFirst, where, ...r }
}
