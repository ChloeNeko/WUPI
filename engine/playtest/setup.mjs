// Creates the playtest cards through the app's own UI: Player Card, Codex, World, Character,
// Scenario. Verifies each landed in IndexedDB. node engine/playtest/setup.mjs
import { connect, run, idb, sleep, shot } from './h.mjs'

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
const save = () => run(`document.querySelector('button[aria-label="Save"]')?.click()`)
const click = async (expr) => { await run(expr); await sleep(700) }

// ---------- Player Card ----------
await go('Player')
await click(`[...document.querySelectorAll('button')].find(b => (b.textContent || '').includes('Add Player'))?.click()`)
await fill('#player-name', 'Bram Otlee')
await fill('#player-desc', "A 28 year old courier turned scavenger, lean and weathered, with river pale eyes and a nose mended badly twice. Quick on his feet, observant, good at remembering routes and faces, fair at skinning a rabbit and worse at holding his tongue. Fights with a short belt knife and a stubborn streak, not with strength. Carries a waxed leather satchel, a flint striker, a waterskin and a coil of good hemp cord. Grew up on the wharves of Highmere, ran letters until the letter trade died, now follows rumor work wherever it pays. Careful with coin, kind to animals, slow to trust.")
await click(save())
console.log('player card saved:', await idb(`return ((await get('wupi.players.v1'))||[]).map(p => p.name)`))

// ---------- Codex ----------
await go('Codex')
await click(`document.querySelector('button[aria-label="New Codex"]')?.click()`)
await fill('#codex-name', 'Brimford Ledger')
const ENTRIES = [
  ['Brimford', 'A frontier trade town of eleven hundred souls on the north bank of the river Brim, where the King\'s Road crosses toward the Ashreach hills. Timber, furs and hill iron move through its yards; the town smells of pitch, woodsmoke and wet rope. It has two bridges, ferry landings, wagon yards, and a market square with a stone bell tower.'],
  ['Cranch', 'Odessa Cranch, mayor of Brimford: a widowed ex caravan mistress in her sixties with a silver hip flask and a ledger memory. Blunt, fair when it suits the town, unforgiving when crossed. She keeps the peace by knowing everyone\'s debts.'],
  ['Drowned', 'The Drowned Mine: an old iron mine in the first valley of the Ashreaches, abandoned thirty years ago when the lower galleries flooded in a single night. The Kiln Family bought the paperwork for almost nothing. Lamps gutter near the third adit, and a mule track climbs to it from the east ford.'],
  ['Kiln', 'The Kiln Family: a brickmaker clan turned moneylenders and smugglers, led by Darya Kiln from the brickworks by the clay pits. They hold debts over half the wagon yards, run unlicensed card nights in the drying sheds, and never forget a slight. Their men wear a kiln brick stamp on their belt buckles.'],
  ['Coster', 'The Salt and Iron Coster: a trading company out of Highmere with a fortified yard and weigh house at the west end of Brimford. They pay fairly, charge precisely, and their factor reports everything to Highmere. Their wagons travel the King\'s Road in convoys of five.'],
  ['Sooth', 'The Sooth Candle: Brimford\'s largest inn. Two stories, a river stone hearth, bad fiddle music on market nights, loft beds for four coppers and a private room for one silver. The innkeeper waters the beer but not the stew.'],
  ['Tithe', 'The Tithe of Ash: a hill custom older than the town. Whoever carries iron or worked metal out of the Ashreaches owes a tenth of it at the boundary stone, in goods or coin, to whoever keeps the stone. Brimford\'s founders paid it. Most newcomers think it is superstition. The hill folk do not.'],
  ['ledger', 'The toll ledger of Brimford: a fat calfskin bound book recording every wagon, toll and bribe at the bridge for forty years. Entries in it can prove debts, smuggling, or worse. Kept in a locked drawer at the weigh house.'],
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
console.log('codex saved:', await idb(`return ((await get('wupi.codex.v1'))||[]).map(c => ({ name: c.name, n: c.entries.length, kws: c.entries.map(e => e.keywords) }))`))

// ---------- World Card ----------
await go('Cards')
await click(`document.querySelector('button[aria-label="New Card"]')?.click()`)
await click(`[...document.querySelectorAll('.menu-item')].find(m => m.textContent.includes('World'))?.click()`)
await fill('#card-name', 'Brimford')
await fill('#card-desc', `A frontier trade town on the north bank of the river Brim, the last settlement before the Ashreach hills. The King's Road runs west to the city of Highmere through four days of forest and ferry crossings; a mule track climbs east into the Ashreaches toward old iron mines and shepherd valleys. North along the river lies fen country and scattered fishing hamlets.

Brimford lives on the crossing: timber rafts from upstream, hill iron, furs, and the wagon convoys of the Salt and Iron Coster. The town is run by Mayor Odessa Cranch from the bell tower square. The Kiln Family, brickmakers turned moneylenders, own half the wagon yards through debt. A small watch keeps order at the bridge and the market.

The Drowned Mine, a flooded old iron mine in the first Ashreach valley, was bought for nothing by the Kilns and is closed off, though hill folk say lights move there some nights. Rumor says a pre hill shrine and richer seams lie below the water line.

The world is low fantasy and gritty: no visible magic among ordinary folk, hard seasons, real prices, and travel that takes real time. People work, haggle, gossip and hold grudges. Danger is mostly human: debt collectors, smugglers, bandits on the forest road, cold water and bad weather.`)
// attach the codex
await run(`(() => {
  const el = document.querySelector('#card-codex');
  el.focus();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, 'Brimford Ledger');
  el.dispatchEvent(new Event('input', { bubbles: true }));
})()`)
await sleep(500)
await run(`document.querySelector('#card-codex').dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))`)
await sleep(400)
await fill('textarea#card-intro', "The carrier's wagon rattles across Brimford bridge at dusk, iron tires drumming on the planks. You have a letter of introduction you never delivered, four coppers, a knife and no plan. The driver calls back that he stops at the Sooth Candle and no further.")
await click(save())
console.log('world card saved:', await idb(`return ((await get('wupi.cards.v1'))||[]).filter(c => c.kind === 'world').map(c => ({ name: c.name, codex: c.codex.length, intro: c.introductions.length }))`))

// ---------- Character Card ----------
await go('Cards')
await click(`document.querySelector('button[aria-label="New Card"]')?.click()`)
await click(`[...document.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Character'))?.click()`)
await fill('#card-name', 'Ivelle Stone')
await fill('#card-desc', `Ivelle Stone, fifty one, owns The Gilded Beak, a pawnshop wedged between a chandler and a burnt warehouse on Cordwainer Street in the port city of Glassvale. Once the finest duelist of the Fence of Sails academy, she retired undefeated after an accident left her left leg stiff, and bought the pawnshop with her winnings. She walks with a blackthorn stick that is heavier than it looks.

Personality: proud, dry witted, unsentimental and impossible to rush. She appraises everything, people included, in the first ten seconds. She keeps every promise she makes and forgives no debt. She hates bullies, debt collectors and the Ostravan nobility, in that order. She never lies outright but tells the truth sideways. She drinks one glass of aquavit at close of business and no more.

Goals: buy back the old Fence of Sails academy building on the square, which the crown creditors of Ostrava seized, and keep her shop's back room exactly as it is.

Secret: sewn into the lining of a moth eaten theater cloak in her back room is the Winter Crown of Ostrava, a circlet of white gold and moonstones that vanished the night the old king fled the harbor in a coal barge. Men from the Ostravan loyalist network still hunt it, and one of them, Corvane, has begun visiting Glassvale's pawnshops with a drawing. Ivelle would rather burn the crown than hand it to anyone, and trusts no one with knowing it exists.`)
await fill('textarea#card-intro', "Rain drums on the awning of The Gilded Beak. Inside, behind a counter of scratched mahogany, a grey haired woman with a blackthorn stick looks you over once, top to bottom, and goes back to polishing a pair of opera glasses. The shop smells of dust, lamp oil and old silver. Bring out what you came to sell, she says, or close the door on your way out.")
await click(save())
console.log('character card saved:', await idb(`return ((await get('wupi.cards.v1'))||[]).filter(c => c.kind === 'character').map(c => ({ name: c.name, cast: c.cast }))`))

// ---------- Scenario Card ----------
await go('Cards')
await click(`document.querySelector('button[aria-label="New Card"]')?.click()`)
await click(`[...document.querySelectorAll('.menu-item')].find(m => m.textContent.includes('Scenario'))?.click()`)
await fill('#card-name', 'The Keeper of Cormorant Point')
await fill('#card-desc', `Situation: Cormorant Point is a granite lighthouse at the end of a shingle spit north of the fishing town of Port Amma, on the cold Farewell Coast. The light must burn every night; coast folk say it keeps the drowned from walking ashore, and the Wick Company pays a keeper to make sure of it. The old keeper, Doss Madrey, is dying of a wet cough in the lamp room cot, too stubborn to leave. The oil store is lower than it should be, and the relief boat has not come.

Goal: Keep the Cormorant light burning through the centenary dark on the fifth night, and see the lighthouse handed to someone who will keep it.

Milestones:
- Take over the keeper's keys and rounds from Doss Madrey.
- Find enough oil or another fuel to last five nights.
- Learn what the light really is and what it keeps back.
- Reach an accord with Port Amma about the light's future.

Endings:
- Good: The light burns on the fifth night and a keeper is settled at Cormorant Point.
- Bad: The centenary dark passes with the lamp dead, and something walks ashore.
- Failure: The keeper's heir dies.

Timeline:
- Day 2, night: The relief boat from Port Amma is due but does not arrive.
- Day 3, noon: A supply cutter puts out from Port Amma if the weather allows.
- Day 4: Fog settles on the coast and shapes are seen on the shallows.
- Day 5, night: The centenary dark, the longest night of the Wick Company's hundred year charter.`)
await fill('textarea#card-intro', "The mail cart leaves you at the foot of the spit with a sack of ship's biscuits, a coil of wick and a letter of engagement from the Wick Company. A mile of wet shingle ends at Cormorant Point, where the tower stands white against a low sky, its lamp guttering even in daylight. Someone is coughing, high up.")
await click(save())
console.log('scenario card saved:', await idb(`return ((await get('wupi.cards.v1'))||[]).filter(c => c.kind === 'scenario').map(c => ({ name: c.name, intro: c.introductions.length }))`))

await shot('setup-cards-page')
console.log('DONE')
process.exit(0)
