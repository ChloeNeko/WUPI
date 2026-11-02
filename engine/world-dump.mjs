// Prints a story's world database: who is where and in what shape, items, places, rolls and the
// undo journal by turn. Read only. bun engine/world-dump.mjs <chat id or path to .db>
import { Database } from 'bun:sqlite'
import path from 'node:path'

const arg = process.argv[2]
const file = arg.endsWith('.db') ? arg : path.join(process.env.APPDATA, 'wupi', 'saves', `${arg}.db`)
const db = new Database(file, { readonly: true })
const show = (title, sql) => {
  console.log(`-- ${title}`)
  for (const row of db.query(sql).all()) console.log('  ' + JSON.stringify(row))
}
show('clock', "SELECT value AS minutes FROM meta WHERE key = 'clock'")
show('locations', 'SELECT id, parent_id AS parent, kind, name, built, danger FROM locations')
show('routes', 'SELECT id, a, b, terrain, round(distance_km, 2) AS km, concealment FROM routes')
show('entities', 'SELECT id, kind, name, location_id AS loc, tier, health, alive, hostile, aware, count FROM entities')
show('vendors', 'SELECT entity_id, trades FROM vendors')
show('skills', 'SELECT entity_id, skill, level FROM skills')
show('abilities', 'SELECT entity_id, name FROM abilities')
show('items', 'SELECT id, name, owner_id AS owner, location_id AS loc, equipped, for_sale, category, value, tier FROM items')
show('money', 'SELECT a.id, a.owner_kind, a.owner_id, a.name, COALESCE((SELECT SUM(amount) FROM ledger WHERE to_account = a.id), 0) - COALESCE((SELECT SUM(amount) FROM ledger WHERE from_account = a.id), 0) AS balance FROM accounts a')
show('ledger', 'SELECT turn, from_account AS from_acct, to_account AS to_acct, amount, memo FROM ledger')
show('rolls', 'SELECT turn, key, round(chance, 3) AS chance, round(roll, 3) AS roll, degree FROM rolls')
show('checkpoints', 'SELECT turn, reason FROM checkpoints')
show('journal by turn', 'SELECT turn, variant, COUNT(*) AS changes FROM undo_log GROUP BY turn, variant ORDER BY MIN(seq)')
