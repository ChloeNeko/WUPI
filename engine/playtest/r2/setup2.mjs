// Round 2: create the three cards + two player cards through the app's own UI.
// node engine/playtest/r2/setup2.mjs
import { connect, run, idb, sleep, shot } from '../h.mjs'

await connect()
await sleep(1000)

const go = async (label) => {
  await run(`window.dispatchEvent(new MouseEvent('mousemove', { clientX: 860, clientY: 8, bubbles: true }))`)
  await sleep(600)
  await run(`document.querySelector('nav.hub button[aria-label="${label}"]')?.click()`)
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
const save = () => `document.querySelector('button[aria-label="Save"]')?.click()`
const click = async (expr) => { await run(expr); await sleep(700) }
const addPlayer = `[...document.querySelectorAll('button')].filter(b => (b.textContent || '').includes('Add Player')).pop()`

// ---------- Player Cards ----------
await go('Player')
await click(`${addPlayer}?.click()`)
await fill('#player-name', 'Odile Ferrow')
await fill('#player-desc', "A 33 year old fen surveyor turned freight jumper: broad shouldered, sunburnt, rope scarred hands, hair kept under a worked kerchief. Reads water and weather like print, strong swimmer, fair with a pole axe, hopeless at cards and flattery. Carries a leather satchel of ink and reed pens, a surveyor's knotted cord, a short pole axe, a tin cup, a tinderbox and a bedroll. Raised in the peat camps north of Emberfen. Counts her coins twice before spending any.")
await click(save())
await click(`${addPlayer}?.click()`)
await fill('#player-name', 'Tansy Grebe')
await fill('#player-desc', "A 24 year old canal courier and glass carrier from the city of Lume: small, quick, ink stained fingers, a burner's scar across one forearm. Knows every bridge and wharf name in Lume, can pack a crate of stemware so it survives a drop, picks up languages and gossip fast, cannot lie with a straight face and knows it. Carries a courier's waterproof tube, a bundle of straw and twine, a folding knife and a clay charm of Saint Ferris. Cheerful, nosy, and kinder than is strictly wise.")
await click(save())
console.log('players:', await idb(`return ((await get('wupi.players.v1'))||[]).map(p => p.name)`))

// ---------- Codex: Emberfen Almanac ----------
await go('Codex')
await click(`document.querySelector('button[aria-label="New Codex"]')?.click()`)
await fill('#codex-name', 'Emberfen Almanac')
const ENTRIES = [
  ['Emberfen', "A market town of nine hundred at the fen's edge under the Cinderfell mountains, built on oak piles and peat cutters' grit. Peat, bog iron, smoked eel and reed thatch move through its quay. The town smells of woodsmoke, tar and cold marsh. Its heart is the Fishgate market; its law is the Weir moot."],
  ['Marram Cross', "A walled wool town two days north on the King's Causeway, where the fen finally gives way to dry chalk. Coach yard, charter bank, gallows by the north gate. House Vellum keeps its counting house there. Emberfen owes Marram Cross money and pretends otherwise."],
  ['Sunken Abbey', "A pre charter abbey half drowned in the fen a mile west of Emberfen, its bell tower leaning out of black water. The order died out long ago; eel folk say the crypt below the water line still holds the brothers' brass and the abbey's bell. Bog paths make the approach treacherous: pools that look like turf and are not."],
  ['Eelers Guild', "The Eelers' Guild runs Emberfen's fisheries and weir, its catches salted and shipped to Marram Cross. Guildmother Sabine Cray, sixty, hard as a boat nail, holds the weir keys and the guild's ledgers. The guild pays the weir watch, settles its own quarrels at the moot, and remembers every slight to its boats."],
  ['House Vellum', "A merchant banking house out of Marram Cross with a factor's office above the Emberfen quay. Factor Ambrose Quill, neat and mild, buys bog iron and peat ash on contract and lends against next season. Vellum paper is good paper, and Vellum patience is short."],
  ['Weir Toll', "The weir toll of Emberfen: every boat, raft and swimming herd pays a tithe of catch or coin at the weir gate, by charter older than the town. The toll funds the weir watch, the mole repair and the moot hall's candle. Smuggling past the weir is theft under the charter, and the guild prosecutes it hard."],
  ['bog iron', "Bog iron lies in beans and pans under the fen turf, dredged in winter, smelted in Emberfen's two bloomeries. It is the town's real wealth, fought over by the guild, House Vellum and anyone with a dredging pole. A full winter's dredging can lift a strong man's year wage."],
  ['Cinderfell', "The Cinderfell mountains wall the fen's east side: slate, old mine workings, snow fern and weather that turns on a coin. Shepherds drive flocks up in June and down before the equinox. The mountain folk pay no weir toll, keep their own dead, and trade bog iron for salt at the Fishgate."],
]
for (let i = 0; i < ENTRIES.length; i++) {
  const [kw, desc] = ENTRIES[i]
  await run(`(() => {
    const kws = [...document.querySelectorAll('[id^="kw-"]')];
    const el = kws[${i}];
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    set.call(el, ${JSON.stringify(kw + ' ')});
    el.dispatchEvent(new Event('input', { bubbles: true }));
  })()`)
  await run(`(() => {
    const ds = [...document.querySelectorAll('[id^="desc-"]')];
    const el = ds[${i}];
    const set = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set;
    set.call(el, ${JSON.stringify(desc)});
    el.dispatchEvent(new Event('input', { bubbles: true }));
  })()`)
  if (i < ENTRIES.length - 1) await click(`document.querySelector('button[aria-label="Add Entry"]')?.click()`)
}
await click(save())
console.log('codex:', await idb(`return ((await get('wupi.codex.v1'))||[]).map(c => ({ name: c.name, n: c.entries.length }))`))

// ---------- World Card: Emberfen ----------
await go('Cards')
await click(`document.querySelector('button[aria-label="New Card"]')?.click()`)
await click(`[...document.querySelectorAll('.menu-item')].find(m => m.textContent.includes('World'))?.click()`)
await fill('#card-name', 'Emberfen')
await fill('#card-desc', `Emberfen, a market town of nine hundred souls on oak piles at the edge of the Grelt fen, under the slate wall of the Cinderfell mountains. The Fishgate market rings the moot hall; the timber quay takes peat barges from the south; two bloomeries smoke on the east bank.

Three powers share the town: the Eelers' Guild under Guildmother Sabine Cray, which holds the weir, the fisheries and the weir watch; House Vellum of Marram Cross, whose factor Ambrose Quill lends against every dredging boat in the fen; and the weir moot, the town's own charter court, which meets when the charter bell sounds.

A mile west, half drowned in black water, stands the Sunken Abbey, dead these three hundred years, its bell tower leaning over its own reflection. The King's Causeway runs north on brushwood and stone two days to Marram Cross, a walled wool town with a charter bank and a gallows. Smugglers slip peat ash and untalled eel past the weir by night; the mountain folk come down for salt; winter dredges bog iron from under the turf.

Low fantasy, no visible magic, real seasons, real prices, real distances. People work, owe, gossip, sue at the moot and hold grudges for a generation. Danger is cold water, bad ice, debt, smugglers, and weather that turns on a coin.`)
await run(`(() => {
  const el = document.querySelector('#card-codex');
  el.focus();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, 'Emberfen Almanac');
  el.dispatchEvent(new Event('input', { bubbles: true }));
})()`)
await sleep(500)
await run(`document.querySelector('#card-codex').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))`)
await sleep(400)
await fill('textarea#card-intro', "The peat barge grinds against Emberfen's timber quay in the first grey light, and the barge master calls that he reloads at dusk, north for Marram Cross. You step off with your pole axe over your shoulder, a satchel of ink, pens and knotted cord, a tinderbox, a tin cup, a bedroll and exactly fifteen coppers sewn into your coat hem. The town is waking: eel smoke, tar, and somewhere the weir gate chains dropping for the first boat.")
await click(save())
console.log('world card:', await idb(`return ((await get('wupi.cards.v1'))||[]).filter(c => c.kind === 'world').map(c => ({ name: c.name, codex: c.codex.length, intro: c.introductions.length }))`))

// ---------- Character Card: Madrigal Vosse ----------
await go('Cards')
await click(`document.querySelector('button[aria-label="New Card"]')?.click()`)
await click(`[...document.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Character'))?.click()`)
await fill('#card-name', 'Madrigal Vosse')
await fill('#card-desc', `Madrigal Vosse, fifty eight, master of the Vosse Glasshouse on Foundry Cut in the canal city of Lume, where the guild furnaces burn night and day. Third generation glassmaker, widow, no children. Tall, grey braid pinned with two iron pips, a scar across her right wrist from a blowpipe burst in her apprentice years.

Personality: exacting, proud, dry as kiln dust. She appraises people the way she appraises cullet: what will survive the furnace. She hates waste, flattery and lateness, keeps every promise she makes about glass and none about prices, and never raises her voice; she lowers it. She will not make weapons or poison phials: glass is for light, not blood, and she has thrown a customs lord's gold back across the counter for asking. She drinks one small glass of ferric brandy when the last pot cools and no more.

Goals: recreate the lost lumine blue, the drowned color of the old guild masters, before the spring Guild Exposition; and buy back the corner warehouse on Foundry Cut that the Barge Company seized for her late husband's debts.

Secret: the lumine blue needs a peculiar calcined bone ash she buys quietly from Nod Halloway, the bone burner on Cinder Row, who digs it from the city's charity plague pits. If the guild knew, she would be expelled and the Glasshouse forfeit. The Barge Company clerk Grijs Melkin has begun asking why her orders of quicklime run so heavy, and what a glasshouse wants with a bone burner's cart; she believes he is fishing for blackmail, and she is right.`)
await fill('textarea#card-intro', "The ferry bell rings somewhere behind you as you shoulder the door of the Vosse Glasshouse open, and the furnace heat hits like a wall. A tall woman in a scorched apron, grey braid pinned up with two iron pips, turns a blob of molten glass at the end of her blowpipe without so much as glancing over. Put that crate where it stands, she says. New carriers knock things over, and I have fired apprentices for less. On the shelf by the door sits a row of unlabeled blue glass, the color of deep canal water at dusk, and none of it is for sale.")
await click(save())
console.log('character card:', await idb(`return ((await get('wupi.cards.v1'))||[]).filter(c => c.kind === 'character').map(c => ({ name: c.name }))`))

// ---------- Scenario Card: The Winterfair of Hollowmoor ----------
await go('Cards')
await click(`document.querySelector('button[aria-label="New Card"]')?.click()`)
await click(`[...document.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Scenario'))?.click()`)
await fill('#card-name', 'The Winterfair of Hollowmoor')
await fill('#card-desc', `Situation: Hollowmoor is a slate roofed village of forty hearths in the Graywater valley, hard under the Long Ridge moraine, three days' cart from anywhere. Tomorrow night opens the centennial Winterfair, a hundred years since the mining charter was signed, and the whole valley is climbing down toward the fair ground by the river meadow. What nobody says aloud: last month's thaw landslide dammed the Graywater a mile upvalley behind a wall of ice, rubble and drowned trees, and the water behind it has been rising ever since. The ice is rotten at its base and getting worse. The prophet Brandt Cowl is right about the flood and wrong about the reason: he preaches it as the mountain's judgment on the mining charter. Headwoman Orsa Dunlin's son Tymon surveyed that ice dam last summer for the charter company and drowned doing it; she cannot bear to hear the river named, and every clock in the valley is set by her.

Goal: Get the people of Hollowmoor up onto Long Ridge before the ice dam bursts on the fourth night.

Milestones:
- Win Headwoman Orsa Dunlin's ear.
- Climb upvalley and see the ice dam with your own eyes, and bring back proof of what it is.
- Ring the fair bell and start the climb to Long Ridge.
- Hidden: Learn the truth of how Tymon Dunlin died and say it out loud to Orsa.

Endings:
- Good: The valley floor stands empty when the ice dam bursts.
- Bad: The dam bursts with the village still asleep below it.
- Failure: Orsa Dunlin dies before the flood.

Timeline:
- Day 1, evening: The prophet Brandt Cowl reaches the fair ground and preaches judgment to the arriving farmers.
- Day 2, morning: The Graywater gauge stone at the ford goes under water for the first time in living memory.
- Day 2, night: The cattle penned on the low meadow break their fence and refuse the pasture.
- Day 3, noon: The ice dam cracks like cannon shot upvalley; snow larks rise in one body.
- Day 4, night: The ice dam bursts.

The valley is low fantasy: no magic, hard weather, real climbing, real cold. Everyone can die of it.`)
await fill('textarea#card-intro', "The pass over Col Hollow ends at a shelf of road above the Graywater valley, and there is Hollowmoor below you: slate roofs, smoke standing straight in the cold, frost banners going up along the fair ground by the river meadow for tomorrow night's centennial. You came up with the tinker's cart for the last copper of your fare, and you carry a bedroll, a hatchet, a striker, a coil of rope, a sack of dried apples and exactly ten coppers. Below the village the Graywater runs high and grey under new ice, wider than the tinker says it should be. He points his whip at the long bare moraine above the valley: Long Ridge, he calls it, and says folk only climb it to cut snow fern.")
await click(save())
console.log('scenario card:', await idb(`return ((await get('wupi.cards.v1'))||[]).filter(c => c.kind === 'scenario').map(c => ({ name: c.name, intro: c.introductions.length }))`))

await shot('r2-setup-cards')
console.log('DONE')
process.exit(0)
