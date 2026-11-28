<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# Metroid workload

This package runs Metroid through the campaign contracts. Execution,
controller interpretation, RAM decoding, setup, and outcome evidence stay in
`nes-workload`; archive search and route reuse stay in `searcher`. ROMs and core binaries are private local inputs.

The registered workload starts a new game through ordinary power-on menus.
Equipment, tanks, boss defeat flags, and the ending flag come from cartridge
work RAM. The decoder maps Samus's screen using name-table membership and scroll
direction, so camera coordinates do not masquerade as player coordinates.
From a door touch until the arrival state, while the door state at `$56` is
neither 0 nor 5, the decoder keeps the map cell of the last frame before the
touch. A touch in a vertically scrolling room flips the scroll direction, and
the screen decode can then name the screen above the one Samus stands in until
the room scroll starts. The decoder applies this rule and the absent boss
reading rule below to every frame, a rooted target's prefix included, so a root
decodes the same as an action that ends at that frame. All
source addresses and meanings are documented beside their constants in
[`nes-games/src/metroid/target.rs`](../../../nes-games/src/metroid/target.rs). Zero health is death; the ending flag is victory. The legacy terminal
identifier is `death_or_ending_v2`.

The default terminal policy is `death_or_bcd_underflow_or_ending_v3`, which also
marks decoded health >=8000 as terminal. The damage routine stores a BCD
subtraction before testing borrow and clearing lethal damage, and a frame
boundary can expose that intermediate value. Six energy tanks cap normal health
at 6999, so an underflowed reading is the largest health any endpoint can
report; because health is the last term of the missile-first preference and the
leading resource term of the health-first one, that endpoint takes a slot at its
location from every legitimate endpoint beside it.
Raw health stays unchanged for replay inspection. Decoding stops at the first
frame the policy calls terminal while the action itself runs to its end, so a
terminal endpoint holds an observation and an emulator state from different
frames. The search neither admits nor snapshots a terminal endpoint, so this
only reaches replay tools, and only when one is pointed at a policy its tape
was not recorded under. The `death_or_ending_v2` predicate is also selectable,
through the evaluator's `metroid_terminal` request field and
`MetroidGame::with_terminal_policy`. Stream headers carry the chosen identifier
and reject a mismatched replay context. Tapes recorded under that predicate
replay under it: `nes-progress` names it, and `metroid-film` defaults to it.

[`nes-games/src/metroid/archive.rs`](../../../nes-games/src/metroid/archive.rs)
records the experimental adapter policy explicitly. The place is
the area, the map cell, boss damage and the Zebetite hits still needed. The
holder identity within a place is the 16-pixel position bucket, posture and
door-transition state. Health and missile stock are same-slot preferences: the
first preference favors missiles and the second favors a balance of the two. The
key's tank count subtracts the 75 missiles each boss kill awards, so a kill
does not relabel every map cell the killer reaches as holding fifteen more
tanks than the cells beside it; the kill still counts through the item term. The Brinstar statue room rewrites both boss bytes to `0x82` when
Samus approaches the statues: bit 7 still counts as the defeat, and each raised
statue adds one more item. The raise opens the passage beneath the statues
without changing position, health or stock, so without that term the opened
state is a same-key duplicate of the entry that triggered it and is never
admitted. Item and tank counts describe discovered capabilities. The staged
plan below supplies the item order, the route cells and the Kraid's door
target; the key's other terms supply no item, room or route. Coverage and pickup
counters are reporting evidence across explored branches, not proof that one
trajectory achieved their union. The count representation and
lexicographic resource preference are policy tradeoffs, not true capability
or resource dominance.

## Actions

An action is a button chord or a missile volley, defined in
[`nes-games/src/metroid/action.rs`](../../../nes-games/src/metroid/action.rs).
Chords come from the shared NES chord draw in the
[package README](../../README.md#chord-draw): the 36 chords of nine D-pad
positions and four A/B states, with no tap button, so a chord never presses
Start or Select, and B from a chord fires whatever the missile toggle holds:
the beam, unless a root ended with missiles armed or a volley's disarm presses
all missed within its limit. A red door takes
five missiles, and a Select tap left missiles armed for every later B press,
so random play spent its stock on whatever it faced before it reached a door.
One draw in 12 is a volley. A volley fires only while something that takes
missiles is in Samus's room: a closed missile door, a boss with health left
or a Zebetite with hits left. Elsewhere it waits 12 frames, the short chord
hold, so a volley can no longer spend missiles in rooms where they open
nothing.

The door objects sit in the object slots at `$0380`, `$0390`, `$03a0` and
`$03b0`. A slot reads 2 while its door is closed and waiting for hits, the
byte at offset 7 is the door palette, which sets how many hits the door takes
(palette 0 takes 5 missiles, palette 2 takes 10, palettes 1 and 3 open to a
beam), and the byte at offset `0x0c` is its name table. A door is in Samus's
room when its name table matches hers at `$030c`. An opened red door is never
loaded as closed again, so it stops counting once opened.

A volley records only a random word and resolves against the decoded state
when it runs, so a recording replays from its actions alone. The count is the
word modulo the missiles held, plus one. The target presses Select until the
toggle at `$010E` reads armed, presses B on every other frame until the
missile count at cartridge `0x879` has dropped by the count or the room holds
no missile target any more, then presses Select until the toggle reads off. A
shot counts only when the count drops, so a shot the game refuses, such as one
from the morph ball, is not counted. Arming and disarming repeat a three-frame
cycle of release, Select, release until the toggle changes, and give up after
12 frames. The leading release lets a volley that follows another volley's
closing Select register a new press, and the repeat covers presses the game
misses: in Tourian a one-frame Select fails on some frames and a press one
frame later succeeds, and the toggle can read the change a frame late, which
the trailing release waits out. Firing gives up after
64 frames without a shot: the game refuses a missile while the last one is
still in flight, and a missile crosses the screen in under 64 frames. With no
missiles, or outside play, a volley waits 12 frames. A volley plans 12
frames: most volleys find no target and wait, and from room entries at the
three Brinstar red doors a volley averaged 13 to 15 frames.

The searcher owns the suffix draw and the retained-input table.
`nes-progress` reads chord-only tapes.

## Archive key

The progress tier is the pair (stage, objective) of a staged plan in
[`nes-games/src/metroid/plan.rs`](../../../nes-games/src/metroid/plan.rs),
declared through the searcher's `search::plan`.
The plan is an ordered list of stages from power-on to Kraid's defeat: the
Maru Mari, energy, the first missile tank, energy, the bombs, energy, Kraid's
door, energy, and Kraid. A state's stage is the first stage whose done test it
fails, so an item taken out of order skips its stage when the plan reaches it.
Each stage climbs one integer:

- An item stage, and the stage to Kraid's door, climbs the index of the map
  cell the state is in along a route of map cells to its goal. Off the route
  the key keeps the parent key's index through `complete`, so a side room
  keeps its parent's tier and walking back along the route lowers it. A route
  stage with no item to take, such as Kraid's door, is done once its last cell
  is reached, and stays done for every descendant.
- An energy stage climbs whole energy units and stays done after a later hit.
  The stages before the Brinstar routes are done at 64 energy: an enemy touch
  in Brinstar costs 8 energy (`$80` at `$95CE` in the Brinstar bank), and 64
  is one touch for each of the eight screens of the shaft at map column 11,
  which the missile and Kraid's-door routes climb. The stage before Kraid is
  done at 80 energy: a touch in Kraid's hideout costs 20 (`$02` at `$95CF` in
  the Kraid bank), and 80 is four touches. Full energy for the tanks held is
  out of reach at Kraid's door on the recorded route, so the stage asks for a
  few touches of margin. It is also done once Kraid is defeated, so a state
  that beats him on less energy is not sent back to refill. The strategy in `metroid.toml` continues past Kraid,
  where this plan ends. Its stage after Kraid is done at 120 energy, six
  touches for the six screens of the hideout shaft at map column 12 that the
  route out climbs, which needs the energy tank in Kraid's room. A touch in
  Norfair costs 10 (`$00` at `$95CE`, `$01` at `$95CF`), and the stage before
  the Ridley elevator is done at 80, one touch for each of the eight screens
  of the shaft at Norfair column 30. A touch in Ridley's hideout costs 24
  (`$40` at `$95CE`, `$02` at `$95CF`), and the stages there, before Ridley's
  door and after Ridley, are done at 96, four touches. There is no energy
  stage between Ridley's door and the fight, because the rooms there supply
  no energy to farm. Its routes run from Kraid's door to the Norfair elevator
  `(22,13)`, from there to the Ridley elevator `(25,24)` and on to Ridley's
  door `(18,29)`, built from the same tables as the routes below, with the
  elevators Brinstar `(22,11)` to Norfair `(22,13)` and Norfair `(25,22)` to
  Ridley's hideout `(25,24)`. A tile is solid below `$80` in Brinstar and below
  `$70` elsewhere (routine `LD651`), and blast tiles run from that bound to
  `$9F` in Brinstar and `$97` elsewhere. In the Ridley bank, room pointers 0
  and 1 point to the same data, so rooms are read through the pointer table
  rather than the disassembly's room labels. The Ridley stage is done on
  Ridley's defeat bit at `$687C`. After the fight the strategy walks to the
  refill rooms before its energy stage: east from Ridley's room `(17,29)`
  along row 29 to `(30,29)`, down to `(30,30)`, and west along row 30 to
  `(27,30)`. The rooms on row 29 next to Ridley's room supply a little energy,
  and a walk east from them can cost nearly all of it, while the enemies in
  the row-30 rooms from `(24,30)` to `(27,30)` refill to 96. The table of the
  route out of the hideout lists row 30 first, from `(20,30)` east to
  `(30,30)`, and then the earlier route from `(18,29)` along row 29 to
  `(30,29)` and up column 30. Without the row-30 cells every state on row 30
  shares the tier of `(30,29)`, the last route cell it crossed on the way
  down. Tested from one refilled state in the refill rooms, three searches
  climbed past `(30,29)` within 50,000 executions and left the hideout within
  120,000 each. Three searches without the row-30 cells were still at
  `(30,27)` or `(30,28)` when they stopped, two at a budget of 1,000,000
  executions and one at 763,600, and none had left the hideout. The route to
  Ridley's door takes the same rooms the other way: east from the elevator
  along row 25 to `(30,25)`, down column 30 to `(30,28)`, row 30 from `(20,30)`
  east to `(30,30)`, then `(30,29)` and west along row 29 to `(18,29)`. The
  energy stage before the door can end anywhere; in three power-on runs it
  ended in the row-30 rooms, where they farmed, and the door's stage climbs
  east from there. Those runs had the shortest path west along row 25 in
  their table and each reached the door this way instead, with the stage's
  credit at `(25,25)` until `(22,29)`, a plateau of 745,600 to 1,392,000
  executions. Back in
  Brinstar the strategy first takes the Ice Beam (bit `$80` of the equipment
  byte), since a Metroid can be killed only once frozen, and without it the
  Metroids in Tourian latch on and drain energy: in one power-on run 44% of
  executions ended in a death while its deepest state was in the stage to
  the Zebetite door, against 10% over the million executions before it. Of the
  two Ice Beams in the ROM's special item tables, Brinstar `(19,9)` and
  Norfair `(26,12)`, the Norfair one is fewer route cells from where the
  stage starts, the Brinstar elevator room `(22,11)`: 19 down the elevator,
  east along row 14, up column 30 and west along row 12, against 28 to
  `(19,9)`, because the shaft at column 22 does not climb from `(22,11)` to
  `(22,10)` and the way there runs back through column 13 and row 7. The stage
  scores the cell a state is in, as the Tourian elevator stage below does,
  and is done on the Ice Beam bit. Picking up the Wave Beam would clear that
  bit, and the stages after this one do not check it again; no route after
  it passes the Wave Beam at Norfair `(18,21)`.
  Before the Tourian
  elevator, the strategy refills missiles to capacity first and then energy to
  within 9.9 of full for the energy tanks held (`100 * energy_tanks + 90`, so
  390 of 399.9 with three tanks), in that order
  because farming missiles costs energy and an energy stage stays done after
  the loss. The `tanks` term counts missile tanks as well as energy tanks, so
  energy goals use `energy_tanks`; the preferences below use `tanks` on
  purpose, to rank by tanks collected of either kind. Past Kraid a route stage
  that leaves its route keeps the index of the last route cell it stood on at
  an action end, except the walk to the refill rooms after Ridley, the walk
  to the Ice Beam and the Tourian elevator stage, which score the cell they
  are in and 0 off the route. On those three walks the off-route rooms are detours, so crediting
  them would spread the stage's draws over dead ends. The way from Kraid back to the Norfair elevator needs
  the other rule: it crosses `(7,24)` in Kraid's hideout only by a loop
  through off-route rooms to the south and west that re-enters `(7,24)` from
  the west, and that loop would score 0.
- The boss stage climbs boss damage. It is done when Kraid is defeated, read
  from Kraid's own status byte: the key keeps the defeated bosses as bits (bit
  0 Kraid, bit 1 Ridley), because Ridley can fall first and a boss count would
  then complete this stage with Kraid alive.

The routes come from the ROM's own tables, read through the
[disassembly](https://github.com/nmikstas/metroid-disassembly/tree/4270d57f9468daebdeea485686e31e26218a780c):
the item positions in each area's special item table, the room number of each
map cell in `WorldMap`, each room's doors and their colour, and each room's
tiles drawn from the area's room, structure and macro tables. Within a
horizontally scrolling stretch Samus walks to the next map cell unless a door
stands between them; in a vertical shaft she climbs or drops to the next cell
where the upper room's bottom two tile rows and the lower room's top two tile
rows are walkable (tile `$A0` or above) in two neighbouring columns, and
leaves sideways only through a door; every door flips the scroll direction.
Blast tiles (`$80` to `$9F`) are open going up, since Samus shoots up, and
open going down only once the route's stage holds bombs. The missile route
avoids red doors, since they open only to missiles. Each route is a shortest
path in that graph except four: the route to Kraid's door, the route to
Ridley's door, which follows the path power-on runs took, the walk to the
refill rooms after Ridley, which follows the path a probe search took, and
the route out of Ridley's hideout, whose table puts the row-30 cells ahead
of its shortest path from Ridley's room. Elevators join Brinstar
`(7,18)` to Kraid's hideout `(7,20)`. The route to Kraid's door joins three
paths. Four cells run from `(20,9)` east along row 9 and up to `(22,8)`, out
of the refill rooms below the corridor. Eleven cells run from `(20,11)` west
along row 11 and up column 13 to `(13,8)`, the way recorded runs went from
the refill rooms. Then comes the shortest path from the bombs room `(25,5)`.
The row-9 cells meet it at `(22,7)` and the row-11 cells at `(13,7)`, both
indexed past the bombs room, so a state on either skips the bombs-room loop.
The energy stage before it is done at any action end with health at 64 or
more, so the route stage can still start off the route, at objective 0.

The place is the area byte, the map cell, boss damage and the Zebetite hits
still needed, so every hit on a boss or a Zebetite column opens a new place
whose draw count starts fresh, and a state that has hurt either never displaces
one that has not. Each damage level stays a separate place in the boss
stage's tier for that damage, and draws spread across the places of a tier. The
holder identity is the position bucket, posture and door state. Tanks,
missiles and health are the preferences that decide which state holds a slot,
in two orders: missiles before health, and health before missiles. Two places
in the same tier are peers whatever their area byte, map row or column. Mother
Brain's defeat counts as one more item in the preferences: in Tourian, her
status byte at `$98` reads 3 to 7, 9 or 10, or the high byte of the escape
timer at `$010B` reads anything but `$ff`.

Boss damage is how far a lineage has worn down the boss of its area.
In Tourian the coordinate reads Mother Brain's remaining hits while her
status byte at `$98` says she is in view (1 idle, 2 hit): 32 minus her hit
count at `$99`, the count she dies at. The status byte clears whenever Samus
is in the other half of her room and once her death sequence starts; her hit
count persists, so the reading falls as
missiles land on her and never rises. It counts four per hit, the damage one
missile does to Kraid or Ridley, so one missile is one boss-damage bucket in
every boss room. Her full health is the reading's ceiling: an execution's
highest reading is at least her full health whenever she has a reading, so a
lineage that leaves her room and returns ranks by her hit count again.
The Zebetite columns are part of the place: the key carries the hits still
needed on every live column slot, so a state that has hit a column is a
different place from one that has not. Without it, a state that fired a
missile into a column shares a slot with the state that did not fire, and the
preferences keep the one with more missiles. A column healing or respawning
moves the state to another place without ranking it above or below the rest of
Tourian. A broken column does rank: the zebetites objective, and the mother_brain
objective while she reads no damage, count the slots reading 2 or 3, so a
slot the game reuses for a new column lowers the objective by that column.
Once she reads damage the mother_brain objective is 5 plus boss damage and
leaves the columns out, because they grow back while Samus fights her. She
reads no damage before the first hit and also while she is out of view. The game keeps five Zebetite slots at
`$0758`, eight bytes apart, with the slot's status at offset 0 (low nibble 1
alive, 2 on the frames the column breaks, 3 once its tiles are cleared) and
its missile hit count at offset 3; a column dies at eight hits while healing
one hit every 64 frames it is not hit, at offset 4's timer, and the game loads
the columns of each screen as Samus enters it and clears a slot whose screen
scrolls out. The state counts the columns reading 2 or 3 as destroyed for the
`zebetite_destroyed` milestone, since a RAM trace of a run to the ending reads
3 at every action end after a column broke. The count falls when a cleared
column's slot is reused, so it counts the broken columns still in a slot, not
every column broken so far.
The game keeps six enemy slots at `$0400`, sixteen bytes apart, with the current
hit points at offset `$0b` and a mini-boss mark in bit 6 of offset `$0f`; `$ff`
hit points mean the slot holds nothing that can be hurt. Cartridge RAM holds
each slot's status at `$6AF4` (0 when unused) and its enemy type at `$6B02`,
with the same spacing. A freed slot keeps its old hit points and mini-boss mark,
so the boss reading comes only from an in-use slot holding Kraid (type 8 in area
`$12`) or Ridley (type 9 in area `$14`). The machine records cartridge RAM from
`$6877` through `$6B52`, which holds every cartridge byte the decoder reads, on
every frame, because a boss can die and free his slot partway through an
action. The key carries the
remaining hit points and the highest reading over the execution's frames in
the current area, and the lineage carries the highest reading it has seen in
its current area. The damage is the difference between that highest and the
remaining hit points, rounded up to buckets of four, so any hit, such as a
one-point bomb hit on Kraid, raises the boss stage's objective. Each area
holds one boss, so the highest starts from zero when the area changes. A
reading that goes absent keeps its last value while Samus stays in the same
map cell outside a door transition, because a hit flashes Kraid's or Ridley's
slot empty for a few frames. Kraid and Ridley regain full health when their
room is re-entered. Mother Brain follows the same rule until
she is defeated. Her hit count persists while she is off screen, but keeping her
reading in other map cells spreads the boss tier's draws over the Tourian
corridor, where no missile reaches her. The reading also drops when the item
count changes, because a kill adds an item. With no reading the damage is
zero. Without the coordinate a state that has landed ten hits on
Kraid shares a cell with one standing in the doorway, and no ordering can
prefer the first.

The key declares two preferences. Both lead with items then tanks. The first
then ranks missiles before health. The second ranks by balance, the smaller of
the missile and energy fractions of capacity, then missiles, then health.
Energy capacity is the health cap for the tank count. A state with no missiles
or no missile capacity has balance zero, and two such states are ranked health
first. A location keeps the best state under each, so at most two, and one
state holds both places when it leads on both. The two disagree on a resource
trade: twenty of twenty missiles at a tenth of full energy takes the first, ten
of twenty missiles at half energy takes the second, and a route that needs both
resources keeps the balanced state beside the stocked one. The order is
recorded as `preference_policy`, apart from `key_policy`, so a search
checkpoint resumes under a revised order and re-ranks each location's holders
from their stored keys.

The key records missile capacity and energy tanks for the balance preference.
They stay out of the tier, the place, the holder identity and the key's own
order, so two states that differ only in capacity compare equal everywhere
else.

The primary progress watermark records equipment bit count **plus boss
defeats**, and missile capacity.
The `milestones.tanks` field combines missile capacity divided by five
and energy tanks (boss capacity bonuses also inflate that field), so it
can improve while the primary watermark stays fixed.
`milestones.areas` is an area bitset, not a count: decimal 3 has two area bits
set. Inspect the individual fields and the verified witness before calling a
run stalled or combining observations into one trajectory.

The live sidecar separately counts observed map cells with a fixed 32 KiB bitmap
over raw area identity and the 32x32 map coordinates. It includes living gameplay
observations across explored branches in this run, and does not claim that one
trajectory visited their union. This observation memory is outside the archive's
logical budget and included in process RSS. The counter never enters archive
keys, input selection, rewards, or deterministic reports; it remains cumulative
when the archive's novelty ledger is compacted.

The last progress record of a run carries `retained_diagnostics`, the
end-of-run census of the live archive.
`live_entries_by_map_cell` maps `area:map_x:map_y` to
`[entries, max health, max missiles, equipment union, selections]`. A milestone
list says the run reached something; this says where the archive still sits,
what the endpoints in each cell can do, and how often the selector drew there. A
cell whose equipment union lacks an item the route out of it needs is covered by
endpoints that can never leave, and the selection count separates a cell the
selector never drew from one it drew and got nothing from.
`live_entries_by_map_cell_and_equipment` splits the same census by the equipment
byte, mapping `area:map_x:map_y:equipment bits` to `[entries, selections]`.
Endpoints holding different equipment in one map cell sit in different progress
tiers and are drawn separately, so a cell's own totals cannot say whether the
endpoints that can open the next door are the ones the selector goes back to.
Both read only cached active endpoints, so they are lower bounds where snapshots
are missing.

Use the common [local evaluation runner](../../../../benchmarks/search/README.md)
for paired search comparisons and full small-campaign replay. `metroid-campaign`
also exposes the native experiment command.

`metroid-film` replays a recorded tape to video. A tape carries no policy
header, so it defaults to `death_or_ending_v2`, the predicate the recorded
tapes were made under, and takes `--terminal-policy` to name another.
`--set-resources HEALTH,MISSILES@ACTIONS` repeats a bounded resource
intervention at that action count, so an input searched from an intervened root
plays back as the searcher saw it. `MetroidTarget::diagnostic_set_resources`
writes only the two health bytes and the missile count, at a paused live
boundary, within the endpoint's own earned capacities. It verifies that no other
RAM byte, mechanical field, byte of the decompressed emulator state or the
frame clock moved, and rolls
both regions back when any check fails. It is a standalone diagnostic, never a
search action and never a generated witness, so a replay must record and repeat
it. The intervention point is validated before any output file exists, and a run
that ends before the point is reported as the unintervened run.

`metroid-map-probe` replays a tape and prints the map cell, resources and the
key's stage and objective at each action endpoint, each key completed from the
one before it. Like `metroid-film` it defaults to `death_or_ending_v2`
and takes `--terminal-policy`, so a recorded tape is not stopped early
by a predicate it was never recorded under. A campaign report names the areas a run entered and counts the
map cells it observed; neither says which cells a route crossed, so neither can
say which neighbour of a reached cell was never opened.

`metroid-strategy-probe` replays a chord tape from power-on on the shared
target under `metroid.toml` or `--strategy`, and prints the stage, objective
and resources at every action where the stage changes and at the last one
(`--every` prints every action, `--wram START:LEN` the frame bytes there, work
RAM first and then the cartridge window, and `--cartridge START:LEN` any span
of cartridge RAM, such as the room's tiles from offset 0; `--frames FIRST:LAST`
prints every frame's record of the `--terms` it names, by default missiles,
health, x, y and boss health, for the actions in that range). It ends with the frame's sha256 and
the game's `rooted_genesis` verdict, so it shows whether the tape ends with
Samus alive in play or in an item pickup before the ending, and which stages it earns on the way; the workload's other root
checks (a goal, a reject or an overrun on the way, a missing endpoint key) are
not applied, and a tape with no actions is refused. `--cartridge` reads the
emulator after the action, so on an action that the target cut short at a goal
or a reject it shows the state after the whole chord, not at the printed frame.

## Shared target

`nes-eval` game `metroid-strategy` runs `MetroidStrategyGame`, the `Metroid`
game on the shared `NesWorkload` target with no hand campaign, under
`metroid.toml` or a request's strategy file, with records when asked. The ROM
image gains cartridge RAM, as in the hand target, because the game declares a
memory window there. Its setup tape is the hand target's power-on walk followed
by the 261 idle frames the hand target waits on this ROM until play starts, so
both start from the same genesis. Its chords are the hand target's, and
its one move is the hand target's volley from [Actions](#actions). The game
offers it at a `missiles` choice site while Samus is in play, alive, holding
missiles and in a room with a missile target. One answer in 12 leaves the
default chord, and the label is the count to fire, drawn evenly from 1 to the
smaller of the missiles held and the missiles the room's target takes, and the
label caps the count at 63. A
closed door of palette 2 takes 10, any other closed missile door 5, the live
Zebetite columns of the screen the hits they still need up to 8, one column's
worth, and a boss in view its health over 4 rounded up, the damage one missile
does, except Mother Brain, who takes one. She counts no second hit within 19
frames of the last, while a volley fires about every 8 frames, so in the four
tapes we measured a burst at her spent most of its missiles for nothing; one
missile per answer spaces the shots by the actions between answers. With
several targets in the room the largest of these counts. Where no
volley can be offered the answer is an ordinary chord, while the hand target's
volley waits 12 frames there. The hand
target draws from 1 to every missile held, and a volley at a door it misses
then spends the whole stock: Tourian's missile doors took 120 to 160 missiles
in one volley in the hand campaign. A `root_input` tape must end alive before the
ending in play or the item pickup pause, so a milestone tape the search
produced roots unedited. `nes-film --game metroid-strategy` films its
witness and milestone tapes, with `--root-input` for a rooted run, from power-on
through the setup walk and the root as for the other strategy games. Its live view reads the same `View` as the hand campaign,
and its trail motion carries no facing, which the decoded state does not hold.

## Archive memory

History compaction starts once the archive's history estimate passes a quarter
of `memory_limit`, and that estimate counts each entry, cell and slot at the
size of its key type, so the key type is a decision input. In the hand campaign
the route key `MetroidArchiveKey` is 26 bytes and the strategy key
`AssertionKey` 32; an archive entry (`entry_bytes` over `MetroidAction`,
`MetroidMilestones` and `MetroidSnapshot`) is 112 bytes under the route key and
120 under the strategy key. A test in `nes-games/src/metroid/keying.rs` holds
these numbers. The two arms compact at different executions, through the entry
size and through the cell and slot maps, so an outcome that decides the Metroid
port is scored on the strategy-keyed arm.

Resident snapshots are charged by `snapshot_memory_charge`: the struct's size
plus its emulator state bytes. `MetroidSnapshot` is 80 bytes. The QuickNES
state it holds is 21,182 bytes, packed with LZ4 to a mean of 8,936 bytes over
the 64 snapshots of one replayed tape (H seed 742890759 to Kraid's defeat), a
charge of about 9,016 bytes per snapshot. The shared target's `NesSnapshot<S>`
is larger: it also holds the strategy's `Accumulator` and an observation with
the decoded state inline, and its charge adds the accumulator's heap bytes.

A power-on run to the ending on the shared target should use `memory_mib`
8192. The archive's `memory_limit` is `memory_mib` less the draw-state and
duration reserves. A power-on archive reaches Mother Brain's room with over a
thousand tiers and 400,000 to 830,000 live entries, and at 2048 its charged
bytes are at that limit there, so maintenance evicts snapshots and a try from
an evicted parent first replays the parent's path from a resident ancestor.
Eight power-on runs at 2048 cost 154 to 163 frames per try in the Mother Brain
stage against 66 to 106 before it; three power-on runs at 8192 cost 63 to 79
frames per try in that stage. At 2048 the same frame budget therefore buys
about half the Mother Brain tries. A run rooted in Tourian holds under 100
tiers and costs 67 to 98 frames per try there at 2048.

## Named milestone evaluation

`workload_diagnostics.named_progress` reports Morph Ball, Bombs, Long Beam,
High Jump, Screw Attack, Varia Suit, Wave Beam, and Ice Beam independently;
Brinstar, Norfair, Kraid's area, Ridley's area, and Tourian independently;
the Kraid door cell, the Kraid and Ridley rooms (a boss health reading above
zero in the boss's area), Mother Brain's room (her status byte reading in
the room or hit), a destroyed Zebetite column, and Tourian's row-7 corridor
at columns 5 and 8, its bottom row (row 11 or below) and that row at columns
8 and 4 or before as route markers; and
Kraid defeated, Ridley defeated, Mother Brain defeated, escape started, and
the ending independently. Mother Brain initialization is not defeat; its $98
state machine is interpreted only in Tourian gameplay. Brief defeat/escape
transitions are latched from each frame without adding search events. Area entry never
implies boss defeat. Equipment is a union of observed gear bits, so beams lost
or replaced later remain recorded. `max_missile_capacity` and `max_energy_tanks`
are separate maxima, not a combined pickup score. Capacity is not a pickup
count: a boss defeat grants 75 additional missiles of capacity.

Every named milestone has a `first_seen` entry. Null means not observed within
this run's scope and budget. `execution` is the first admitted execution that
observed it; `route_action_end_frame` is the action endpoint on that discovered
input, **not** cumulative emulator work. Cartridge RAM is read after a held
controller action, so this is not an exact within-action pickup timestamp.
The finite vocabulary bounds observer memory and the number of saved tapes.
These fields are reporting-only: they do not change keys, rewards, input draws,
champion ordering, or continuation scheduling.

The common runner saves each first-discovery input under `milestone-inputs/`
and replays it on two independent targets, checking both the named milestone
and the deterministic endpoint. Beside each first discovery the campaign keeps
three more tapes per milestone, `NAME-energy.json`, `NAME-missiles.json` and
`NAME-boss.json`: the living action endpoint that satisfied the milestone with
the most health (missiles breaking ties), the one with the most missiles
(health breaking ties), and the one that left the boss in view the least
health (missiles then health breaking ties; written only while a boss reading
is present), each rewritten whenever a later endpoint strictly beats the held
one. A first
arrival is usually drained, so a search rooted at it starts short of what the
archive already holds at that place; these tapes make the best-stocked arrival
available as a root. They are not verified by the runner. Its main champion/victory witness separately
reports one trajectory's named progress. Do not call a union over search branches
one successful playthrough. Discovery-tape verification is charged to the
verification phase; the bounded export cost during discovery is part of search.
A first named discovery reconstructs its tape regardless of output configuration,
so publication options cannot alter deterministic report counters.
The live observer includes only observations admitted in this run, not a restored
archive's complete history. A missing field in a report means **unavailable**,
not zero. A retained champion replay cannot establish everything a search
explored or prove that no other branch defeated a boss.

The names and boss flags follow
[`Metroid_Defines.asm`](https://github.com/nmikstas/metroid-disassembly/blob/4270d57f9468daebdeea485686e31e26218a780c/Source_Files/Metroid_Defines.asm),
with the defeat write in `Bank07.asm` at `LDD75`: `(InArea & 0x0f) >> 1`
stores 1 at $687B for Kraid and 2 at $687C for Ridley. The key reads Mother
Brain's remaining hits into Tourian's boss health at four per hit while her
status byte says she is in view, with her full health as the ceiling of the
highest reading. It keeps the live Zebetite columns' remaining hits in the
cell below the map cell, and carries a lineage's highest reading across map
cells within one area. Named progress
(`metroid-named-progress-v3`) records the Kraid and Ridley defeat flags, Mother
Brain's state, latched Tourian events and the destroyed Zebetite column, and
binds Mother Brain's room to her status byte. Route timestamps exclude genesis
setup. The replay probe reports action execution work and setup separately, and
probes and backend snapshot replay are outside the execution-work counter. The
campaign stream format is v5, the snapshot checkpoint format is v13, and the
full-result digest format is v9. The combined capacity score is a separate named score.

Retrospective replay, without submitting an existing solution to search:

```sh
cargo build --release --manifest-path workloads/nes/Cargo.toml --bin nes-progress
workloads/nes/target/release/nes-progress metroid CORE ROM searched-input.json > progress.json
```

The tool starts from ordinary new-game genesis, records named discoveries,
repeats the replay, and includes ROM/core/input hashes and the prepared native
execution digest in its v3 report. Earlier reports lack the dependency identity
and cannot be compared as the same replay. In its replay report,
`first_seen.execution` counts tape actions, not historical search executions.
