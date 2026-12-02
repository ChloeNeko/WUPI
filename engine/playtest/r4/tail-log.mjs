// Decode the Tee-Object UTF-16LE dev log and grep. node r4/tail-log.mjs [pattern] [lastN]
import fs from 'node:fs'
const path = process.argv[3] ? process.argv[2] : 'C:/WUPI/engine/playtest/r4/dev.log'
const pattern = process.argv[3] ?? process.argv[2]
const lastN = process.argv[4] ? parseInt(process.argv[4]) : (process.argv[3] ? parseInt(process.argv[3]) : 40)
let buf = fs.readFileSync(path)
if (buf[0] === 0xff && buf[1] === 0xfe) buf = buf.subarray(2)
const text = buf.toString('utf16le')
const lines = text.split(/\r\n|\r|\n/).filter((l) => (pattern ? l.includes(pattern) : l.includes('[ai]')))
for (const l of lines.slice(-lastN)) console.log(l)
