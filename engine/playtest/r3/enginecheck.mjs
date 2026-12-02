// Quick app/engine status probe. node r3/enginecheck.mjs
import { connect, run, state } from './h3.mjs'
await connect()
const dom = await run(`(() => JSON.stringify({
  url: location.pathname,
  bodyHas: document.body.innerText.slice(0, 400),
  chip: [...document.querySelectorAll('*')].filter(e => e.children.length === 0 && /Waking|Asleep|Engine/i.test(e.textContent||'')).map(e => e.textContent.trim()).slice(0,5),
}))()`)
console.log(dom)
try {
  const st = await run(`window.__TAURI__ ? window.__TAURI__.core.invoke('ai_status') : (window.__TAURI_INTERNALS__ ? await window.__TAURI_INTERNALS__.invoke('ai_status') : 'no tauri global')`)
  console.log('ai_status:', JSON.stringify(st))
} catch (e) { console.log('ai_status err', String(e).slice(0, 200)) }
process.exit(0)
