// Read-only query: node r4/wq.mjs <chatId> "<sql>" (bun:sqlite, readonly)
import { spawnSync } from 'node:child_process'
const db = `${process.env.APPDATA}/wupi/saves/${process.argv[2]}.db`
const r = spawnSync('bun', ['-e', `
  const { Database } = require('bun:sqlite');
  const db = new Database(process.argv[1], { readonly: true });
  try { console.log(JSON.stringify(db.query(process.argv[2]).all(), null, 1)) }
  catch (e) { console.log('ERR ' + e.message) }
`, db, process.argv[3]], { encoding: 'utf8', timeout: 30000 })
console.log(r.stdout || r.stderr)
