// Round 4 card setup: ONE Player Card, ONE Codex, ONE World card (with scenario sections).
// Every click goes through clickOnce (one selector, one click, logged). node r4/setup.mjs
import { connect, run, idb, sleep, shot, clickOnce } from './h4.mjs'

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

// ---------- Player Card (adult, stated) ----------
await go('Player')
await clickOnce(`[...document.querySelectorAll('button')].find(b => (b.textContent || '').includes('Add Player'))`, 'Add Player')
await fill('#player-name', 'Senna Vale')
await fill('#player-desc', "Senna Vale, 26 years old, a grown woman and a tide diver by trade: she swims wrecks and fetches up cargo for the salvagers. Lean and salt bitten, short black hair, a scar across the left calf from a propeller. Strong at swimming, diving and holding her breath, good at reading tides and currents, fair with nets, knots and a short knife. Bad at sums, worse at letters, quick to spend and quicker to blush. Warm blooded and restless ashore, loyal once earned, lies badly and knows it. Owns nothing but her gear and her nerve.")
await clickOnce(`document.querySelector('button[aria-label="Save"]')`, 'save player card')
console.log('player card saved:', await idb(`return ((await get('wupi.players.v1'))||[]).map(p => p.name)`))

// ---------- Codex ----------
await go('Codex')
await clickOnce(`document.querySelector('button[aria-label="New Codex"]')`, 'New Codex')
await fill('#codex-name', 'Marrowick Sound')
const ENTRIES = [
  ['Marrowick', "A walled harbor town of twenty five hundred souls where the river Vesper meets the Salt Strait. Fishcross market sits inside the landgate walls, Cordage Street runs down to the quay with its chandlers and rope sheds, Low Street follows the water with taverns and the Amber Rose, and Strandlea beach holds the salvagers' yard below the town. The Registry office on the quay collects tariffs and berthing dues. Fog rolls in off the strait most evenings and the fog bell rings all night."],
  ['Sandever', "Maud Sandever, 34 years old, master of the salvagers' yard on Strandlea beach: wreck rights, beach crews, boats and grapples. Broad shouldered, close cropped grey at the temples, blunt to the point of rude, exact about wages and debts, slow to warm and quick to throw a man off her beach. She wants the lease of the old lighthouse on the Widow's Tooth, the headland north of the harbor mouth, and she keeps her brother Pell out of the Undertow's debt books. Nobody asks how her crews are always first onto a wreck. Fewer still ask twice."],
  ['Marsh', "Ivetta Marsh, 47 years old, called the Widow of Low Street: she runs the Undertow, Marrowick's quiet second law. Protection money on stalls and moorings, smuggling through the tide pools, and the Amber Rose pleasure house. Small, soft spoken, dressed in widow's grey, keeps a boat hook by her chair and every debt in her head. Her crew are the Cutters, dockside men in salt grey coats with hooked knives, never more than two together. She never shouts and she never forgets."],
  ['Brant', "Harbormaster Corah Brant, 51 years old, master of the Registry: tariffs, berths, pilots' bonds and salvage duty. Tall, dry, lawful as a ledger and ambitious underneath it. She wants the lighthouse lease on the Widow's Tooth for its dues and has doubled the salvage duty on beach goods to squeeze the wreck yard. She despises the Undertow and underpays her own clerks."],
  ['Coraline', "Coraline Mere, 29 years old, the Amber Rose's premier courtesan: a grown woman, warm voiced and sharp eyed, dark skin, gold rings. She names her terms the way a chandler names a price: half a silver for an hour, a full silver for the night, coin first, kindness extra, nothing she hasn't agreed to. She takes real pride in her work, keeps her own room at the Amber Rose, and hears everything Low Street says. Hers are the softest ears in Marrowick for sale."],
  ['Ilma', "Ilma, 27 years old, keeper of the Salt Lantern baths on Cordage Street: steam rooms, a cold plunge, oil and a scrub board, a copper for the common bath, two coppers for a private tub. Quiet, reserved, strong handed, few words and a long look. She warms slowly and only on her own terms, closes the baths at the evening bell, and lives above them alone. Grown woman, no crew, no patron, no patience for drunks."],
  ['Joli', "Joli, 22 years old, deckhand on the coastal packet Petrel that runs Marrowick to Fenford twice a week: a grown man, sun bleached braid, easy grin, flirtatious with everyone and shy under it. Between tides with pay in his pocket he drinks one beer at the Half Tide and makes the rounds of the market. He swims well, owes small sums everywhere, and goes wherever the evening suggests."],
  ['Abbey', "The Sunken Abbey: a drowned monastery in the tide pools below the Gullwreck cliffs, an hour's walk north of Marrowick. The chapel roof fell in generations ago, the lower cells flood to the roof at high tide, and the Abbess's crypt lies somewhere beneath, past a silted arch. Smugglers cache goods in the outer cells. The way down is a cut stair, slick and half gone; at high water the whole floor is under. Strand folk say the nuns never left."],
  ['Pale Queen', "The brig Pale Queen, out of Fenford with wool, whale oil and a strongbox: a two masted coaster on the Fenford run. The wreck trade is Marrowick's oldest argument: the salvagers' yard claims beach rights by custom, the Registry claims salvage duty by charter, and the Undertow takes whatever lands in the dark. The Whaleback ridge north of the harbor mouth has wrecked ships for as long as the town has kept bells."],
  ['Half Tide', "The Half Tide, Marrowick's sailors' inn on the quay by the fish market: low ceilings, salt white walls, good eel stew at a copper the bowl, small beer two coppers the pot. A bunk in the sail loft costs three coppers, a private room one silver. The landlord Tammo, 55, keeps order with a razor strop and a loud good night. News lands at the Half Tide before it reaches the Registry."],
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
await fill('#card-name', 'Marrowick')
await fill('#card-desc', `A walled harbor town on the Salt Strait where the river Vesper meets the sea. Salvage, tariffs, fog and secrets. Low fantasy, hard money, wet rope, adult people.

Marrowick lives off what the sea gives and takes. Fishcross market fills the landgate square; Cordage Street runs down to the quay past rope sheds, chandlers and the Salt Lantern baths; Low Street follows the water with taverns and the Amber Rose pleasure house; below the walls, Strandlea beach holds the salvagers' yard and its boats. The Registry office on the quay collects the harbor's dues. North of the harbor mouth the Widow's Tooth headland carries the old lighthouse, and beyond it the Whaleback ridge where ships come apart in fog. An hour north along the shore, below the Gullwreck cliffs, the Sunken Abbey drowns and drains twice a day. The coast road runs south to Fenford, the inland market town, half a day away.

Three powers share Marrowick and none of them like the others: Harbormaster Corah Brant and her Registry, lawful and ambitious; Ivetta Marsh, the Widow of Low Street, whose Undertow takes its cut from stalls, smugglers and beds alike through her Cutters; and Maud Sandever's wreck yard, first onto every beach and quick to defend the custom. Between them: sailors, fishers, bathhouse steam, market stalls and the fog bell.

Goal: Make your stake in Marrowick and see the wreck of the Pale Queen settled your way: who keeps its cargo, and who answers for the light that moved on the Widow's Tooth.

Milestones:
- Deed of the Wreck: the player holds the Pale Queen's true manifest, the paper that says what she carried and who paid.
- Strandlea Trust: Maud Sandever trusts the player enough to take them with her to the light on the Widow's Tooth.
- Hidden: Arranged: the player learns the Pale Queen was wrecked on purpose, and that it was paid for ashore.

Endings:
- Slack Water: the true manifest is out in the open and the false light named before the town, whoever falls for it.
- The Undertow Takes: failure, if the sixth day dawns with the manifest lost, sold or drowned, or Maud Sandever dead or in the Registry's cells.

Timeline:
- Day 1, dusk: Ivetta's Cutters work Fishcross market, collecting dock insurance from the stallholders.
- Day 2, morning: the Registry posts a doubled salvage duty on beach goods at Fishcross.
- Day 2, night: fog on the strait, and a light shows and moves along the top of the Widow's Tooth.
- Day 3, dawn: the brig Pale Queen comes apart on the Whaleback; the tide brings in spars, cargo and bodies.
- Day 3, evening: the Registry posts the salvage auction for noon of the fifth day at Fishcross.`)
await run(`(() => {
  const el = document.querySelector('#card-codex');
  el.focus();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, 'Marrowick Sound');
  el.dispatchEvent(new Event('input', { bubbles: true }));
})()`)
await sleep(500)
await run(`document.querySelector('#card-codex').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))`)
await sleep(400)
await fill('textarea#card-intro', "The coastal packet Petrel comes into Marrowick on the evening tide, and you step off at the quay stairs with the fog already eating the harbor mouth. In your purse you carry four silver and eight coppers, every coin you own. Your sealskin bag holds your diving knife, a hand line and cork float, a storm lantern, a tinderbox and a whetstone. Fishcross market is closing behind you, stallholders weighing their boxes, and two men in salt grey coats with hooked knives are telling a fishwife how much it costs to keep a stall by the water now. A fog bell rings, slow and regular, from somewhere north along the cliffs. You have dived for salvage before, and they say Marrowick drowns a ship every winter. The town smells of eel stew, tar and coming rain.")
await clickOnce(`document.querySelector('button[aria-label="Save"]')`, 'save world card')
console.log('world card saved:', await idb(`return ((await get('wupi.cards.v1'))||[]).filter(c => c.kind === 'world').map(c => ({ name: c.name, codex: c.codex.length, intro: c.introductions.length }))`))

await shot('r4-setup-cards')
console.log('DONE')
process.exit(0)
