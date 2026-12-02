// Retrying read-only DB helpers (the story DB can be briefly locked by the app's writes).
import { sleep, sqlq } from './h4.mjs'

export async function q(chatId, sql) {
  for (let i = 0; i < 10; i++) {
    const r = sqlq(chatId, sql)
    if (Array.isArray(r)) return r
    if (i === 9) return Array.isArray(r) ? r : [{ error: String(r && r.error || r).slice(0, 150) }] // give up, safe wrapper
    await sleep(1200)
  }
}
export const money = (cid) => q(cid, `SELECT a.id, a.owner_kind, a.owner_id, a.name,
  COALESCE((SELECT SUM(amount) FROM ledger l WHERE l.to_account = a.id), 0) - COALESCE((SELECT SUM(amount) FROM ledger l WHERE l.from_account = a.id), 0) AS balance
  FROM accounts a ORDER BY a.id`)
export const inv = (cid) => q(cid, 'SELECT i.id, i.name, i.quantity, i.owner_id, i.location_id, i.for_sale FROM items i ORDER BY i.id')
export const npcs = (cid) => q(cid, 'SELECT e.id, e.name, e.kind, e.location_id, e.tier, e.alive, e.hostile, e.aware FROM entities e ORDER BY e.id')
export const locs = (cid) => q(cid, 'SELECT l.id, l.name, l.kind, l.parent_id, l.built FROM locations l ORDER BY l.id')
export const clock = (cid) => q(cid, "SELECT key, value FROM meta WHERE key LIKE '%now%' OR key LIKE '%clock%' OR key='opening'")
export const ledger = (cid) => q(cid, 'SELECT id, turn, from_account AS f, to_account AS t, amount, memo FROM ledger ORDER BY id')
export async function whereIs2(cid) {
  for (let i = 0; i < 6; i++) {
    const r = (await import('./h4.mjs')).whereIs(cid)
    if (!r || !r.error) return r
    await sleep(1200)
  }
}
export const ck = (label, obj) => { }

export const safe = (x) => Array.isArray(x) ? x : [{ error: String(x && x.error || x).slice(0, 150) }]
