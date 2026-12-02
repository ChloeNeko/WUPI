// Round 3 card setup: ONE Player Card, ONE Codex, ONE World card (with scenario sections).
// Every click goes through clickOnce (one selector, one click, logged). node engine/playtest/r3/setup.mjs
import { connect, run, idb, sleep, shot, clickOnce } from './h.mjs'

await connect()
await sleep(1000)

const go = async (label) => {
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await clickOnce(`document.querySelector('nav.hub button[aria-label="${label}"]')`, `nav ${label}`)
  await sleep(900)
}
const fill = async (sel, val) => {
  const ok = await run(`(() => {
    const el = document.querySelector('${sel}');
    if (!el) return false;
    const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, 'value').set.call(el, ${JSON.stringify(val)});
    el.dispatchEvent(new Event('input', { bubbles: true }));
    return true;
  })()`)
  if (!ok) throw new Error('no element ' + sel)
}

// ---------- Player Card ----------
await go('Player')
await clickOnce(`[...document.querySelectorAll('button')].find(b => (b.textContent || '').includes('Add Player'))`, 'Add Player')
await fill('#player-name', 'Sefa Marren')
await fill('#player-desc', "A 24 year old keelboat deckhand just paid off the Sarn barges for the season. Broad shouldered and quiet, rope calluses on both hands, a faded anchor inked on her left forearm. Strong at swimming, knots and rope work, and reading weather and water. Fair at mending nets, patching hulls and any honest heavy labor. Bad at lying, worse at letters, and slow to sum past ten. Holds her temper until mocked, then holds nothing back. No family on either bank. Careful with coin, loyal once earned, slow to trust.")
await clickOnce(`document.querySelector('button[aria-label="Save"]')`, 'save player card')
console.log('player card saved:', await idb(`return ((await get('wupi.players.v1'))||[]).map(p => p.name)`))

// ---------- Codex ----------
await go('Codex')
await clickOnce(`document.querySelector('button[aria-label="New Codex"]')`, 'New Codex')
await fill('#codex-name', 'Tarnwick Water')
const ENTRIES = [
  ['Tarnwick', "A river port of two thousand souls where the Sarn widens into tidal marsh on its way to the sea. Stone Quay runs along the waterfront, the fish market at its west end, warehouses and the weigh house at its east. Streets of plank and cobble climb the bluff above: the rope walk, the chandlers, Mother Ock's cookshop, the Nine Cranes inn, the Pilots' Hall. The Portreeve governs from the toll house by the stone stairs. Everyone in Tarnwick lives off the river: fish, freight, pilots, tolls and what swims past the ledgers."],
  ['Hallow', "Bruna Hallow, pilot mistress of the Pilot Brotherhood, forty six years old, gray braid, river burned skin and a voice that carries over wind. Blunt to the point of rudeness, exact about favors owed, superstitious about the river and honest about everything else. She holds the deepest water license on the Sarn bar. She wants her father's pilot boat, the Kittiwake, back from the Portreeve's impound, and she wants her brother Tam out of Mab Vetch's crew. She despises the new bar toll and the man who made it."],
  ['Vetch', "Mab Vetch runs the waterfront's other law: protection mooring fees, pilferage from the bonded warehouse, unmarked boats by night. Fifty, small, soft spoken, keeps a ledger of favors in her head and a boat hook within reach. Her crew, the Gaffmen, work the quays in twos and threes wearing tarred hats. Vetch never shouts and never forgets. She is owed something by nearly everyone who works the water, and she collects quietly."],
  ['Kittiwake', "A gaff rigged pilot cutter, thirty two feet, varnished spars, a Swan figurehead worn smooth by two generations of Hallow hands. Impounded by the Portreeve over unpaid bar tolls and chained at the toll house stairs. The Brotherhood's pride and Bruna Hallow's inheritance. The Portreeve has set it for auction on the fourth day."],
  ['Saltery', "The old Saltery: a dissolved salt merchants' guild house half sunk into the marsh a mile downriver of Tarnwick. Its outer vaults stand above the tide line and are said to be used by smugglers; its lower count room and cellars flood at high water. Bricked windows, a collapsed roof over the packing hall, and a stone jetty leaning into the mud. Town children dare each other to the door. Lights are sometimes seen there on moonless nights."],
  ['Brotherhood', "The Pilot Brotherhood: the closed guild of boat pilots who guide freight over the shifting Sarn bar. Twelve licensed pilots, a shared tide book, and a rule that no member carries cargo or runs goods. The Brotherhood answers to its own license board, not the Portreeve, which is exactly why the Portreeve wants to break it with the new bar toll."],
  ['Quill', "Portreeve Ambrose Quill, appointed by the river charter company: a narrow man with clean cuffs and a scale model of the harbor in his office. He has declared a new bar toll on every boat crossing the Sarn mouth and begun impounding the boats of those who refuse, the Kittiwake first. He calls it fair harbor dues. The fishermen call it theft with paperwork."],
  ['Ostermill', "A weaving town half a day upriver by the tow road, four hours walking, six hours hauling against the current. Carters and mule trains carry wool down to Tarnwick and salt and iron back up. The tow road is raised and ditched but quiet, with a way stone at the half mile and the Hangman Alder at the bend where the road leaves the marsh."],
  ['weighbeam', "The public weighbeam at Tarnwick fish market, an old iron balance on a stone post. Fishermen whisper that it has been shaved: that a false brass pin in the beam makes every catch read light by a twentieth, and the difference vanishes into the toll house. Quill's clerk Wicke attends it every morning. Whoever proved the shave would turn the whole market against the toll."],
  ['Cranes', "The Nine Cranes, Tarnwick's biggest inn: three stories of black timber on the Quay, nine crane weathercocks on its ridge, cheap beer, good eel pie, loft beds for three coppers and a private room for one silver. Boat crews, carters and off duty pilots drink there. News lands at the Nine Cranes before it reaches the toll house."],
]
for (let i = 0; i < ENTRIES.length; i++) {
  const [kw, desc] = ENTRIES[i]
  await run(`(() => {
    const el = [...document.querySelectorAll('[id^="kw-"]')][${i}];
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    set.call(el, ${JSON.stringify(kw + ' ')});
    el.dispatchEvent(new Event('input', { bubbles: true }));
  })()`)
  await run(`(() => {
    const el = [...document.querySelectorAll('[id^="desc-"]')][${i}];
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    set.call(el, ${JSON.stringify(desc)});
    el.dispatchEvent(new Event('input', { bubbles: true }));
  })()`)
  if (i < ENTRIES.length - 1) await clickOnce(`document.querySelector('button[aria-label="Add Entry"]')`, `Add Entry ${i + 2}`)
}
await clickOnce(`document.querySelector('button[aria-label="Save"]')`, 'save codex')
console.log('codex saved:', await idb(`return ((await get('wupi.codex.v1'))||[]).map(c => ({ name: c.name, n: c.entries.length }))`))

// ---------- World Card ----------
await go('Cards')
await clickOnce(`document.querySelector('button[aria-label="New Card"]')`, 'New Card')
await clickOnce(`[...document.querySelectorAll('.menu-item')].find(m => m.textContent.includes('World'))`, 'menu World')
await fill('#card-name', 'Tarnwick')
await fill('#card-desc', `A tidal river port on the Sarn, two miles above the bar, where pilots, fishermen and freight meet, argue and cheat each other. Low fantasy, hard money, wet rope. The Portreeve's new bar toll has the whole waterfront choosing sides.

Tarnwick lives on the crossing trade. Stone Quay holds the fish market at its west end and the weigh house and bonded warehouse at its east; plank streets climb the bluff to the rope walk, the chandlers' row, Mother Ock's cookshop and the Nine Cranes inn. The Pilot Brotherhood's hall faces the water from the north stair. The Portreeve governs from the toll house by the stone stairs, where impounded boats sit chained, the pilot cutter Kittiwake among them.

Three powers share the waterfront and none of them like the others: Portreeve Ambrose Quill with his charter company seals and his new toll; the Pilot Brotherhood, a closed guild of bar pilots who answer to their own license board; and Mab Vetch, who runs mooring fees, warehouse pilferage and the quiet trade through her Gaffmen and is owed something by nearly everyone who works the water. The fishermen and carters between them take whichever side pays or protects.

A mile downriver, half sunk into the marsh, stands the old Saltery: a salt guild house with bricked windows, smugglers in its outer vaults and a lower count room that floods at high tide. The tow road runs upriver to the weaving town of Ostermill, half a day's walk, carters and mules on it most days. The world beyond is ordinary: hard seasons, real prices, human danger, no magic that anyone admits to.

Goal: Keep the pilot boat Kittiwake with the Pilot Brotherhood. See Bruna Hallow keep her boat and her pilot's license past the Portreeve's auction on the fourth day.

Milestones:
- Deputy of the Channel: Bruna Hallow trusts the player enough to name them her deputy on the water.
- The Shaved Beam: the player holds the false brass pin from the fish market weighbeam.
- Hidden: The Winter Run: the player learns what Mab Vetch holds over Bruna Hallow.

Endings:
- The Kittiwake Sails: the fourth day ends with the Kittiwake still in the Brotherhood's hands and the bar toll broken or beaten.
- A Closed River: failure, if the fourth day ends with the Kittiwake sold out of the Brotherhood, or if Bruna Hallow dies.

Timeline:
- Day 1, evening: Vetch's Gaffmen work the fish market stalls for the new mooring fee.
- Day 2, morning: the Portreeve's clerk posts the auction banns at the Nine Cranes, the Kittiwake listed first.
- Day 2, night: boats unload at the Saltery's outer vaults in the dark.
- Day 3, noon: the Ostermill wool convoy reaches Tarnwick and freight wages spike for a day.
- Day 3, dusk: a toll kiosk on the Stone Quay burns in the night.
- Day 4, noon: the Portreeve's auction of impounded boats at the Stone Quay stairs.`)
await run(`(() => {
  const el = document.querySelector('#card-codex');
  el.focus();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, 'Tarnwick Water');
  el.dispatchEvent(new Event('input', { bubbles: true }));
})()`)
await sleep(500)
await run(`document.querySelector('#card-codex').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))`)
await sleep(400)
await fill('textarea#card-intro', "The keel barge Sarn Pearl ties up at Tarnwick's Stone Quay as the fish market is closing for the evening. You have your pay off in your purse, one silver and eleven coppers, and a tarred canvas bag holding a hooded lantern, a boathook, a tinderbox, a whetstone and a coil of good hemp line. Down the quay two men with gaff hooks are telling the last fish seller about a mooring fee nobody has ever charged before. Above you an inn sign creaks: The Nine Cranes. The river smells of eel, tar and coming rain.")
await clickOnce(`document.querySelector('button[aria-label="Save"]')`, 'save world card')
console.log('world card saved:', await idb(`return ((await get('wupi.cards.v1'))||[]).filter(c => c.kind === 'world').map(c => ({ name: c.name, codex: c.codex.length, intro: c.introductions.length }))`))

await shot('r3-setup-cards')
console.log('DONE')
process.exit(0)
