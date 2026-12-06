# Circuit tracks

A design for looping, multi-lap tracks. Not implemented. Generated tracks,
existing layout codes, saves and the determinism digest stay as they are.

## What a track is today

A track is an open list of 4 m segments (`track::SEG_LEN`), driven from
the first to the last. The car has no heading. Its state is distance
along the road `z`, speed `v`, offset from the centre `x` and lateral
speed `vx` (`car.rs`). A bend is a sideways push `κ·v²`, not a turn in
the plane, so the road is a polyline in one dimension. Nothing in the
sim integrates curvature into a world position.

Checkpoints are strictly ascending segment indices. The last one is the
finish. `Race::cross_gates` records a margin and a split as the car's
`z` passes each gate, adds the next section's timer allotment, and sets
`Phase::Finished` on the last gate. The only other ending is
`Phase::TimeUp`. There is no lap counter.

The timer is the arcade kind: the first section's allotment is the
start, each gate adds the next, and leftover time carries. Splits are
the race tick of each crossing. The ghost stores one finishing tick and
the input log per track key (`ghost.rs`); it is drawn beside the player
and never affects the hash. A replay is that log plus the seed (or, for
a custom race, the layout code). `state_hash` covers the run, the track
and the race, not the biome and not a lap count, because there is no
lap count.

Traffic is `z = z0 + v·t` on a fixed lane (`traffic.rs`). It does not
wrap. Bots plan a speed profile with a backward pass from the last
segment to the first (`bot/profile.rs`) and look ahead by segment index
(`sight`, capped at 160 m). The perfect bot's beam search walks corners
in order along that finite list. The editor cuts the same list into
runs (`editor/model.rs`); a layout code is that list, its gates, objects,
traffic and an optional proof (`layout/code.rs`, formats 1–3). Format 1
and 2 codes, and format 3 for PARIS only, are the spellings that exist
today. A generated run is five point-to-point tracks. A custom race is
one layout, saved as run-file format 2 with the layout code inside; a
generated run file is still format 1.

`race_cap` is four minutes, or longer when the finish is more than
3,840 m away. No generated track is that long.

## Recommendation

Add circuits as a property of a **layout**, not of the generator. A
generated run stays five point-to-point tracks. A circuit is raced as a
custom race. Build the raced `Track` by **tiling one lap N times** into
the point-to-point track the sim already knows how to drive. Do not put
`z % length` on the car, the bots or the replay of an existing track.

Tiling is the small version of a loop that keeps the current finish
rule, the backward pass, sight across the start/finish line (lap 2's
segments are literally next), the proof, and the replay. A modulo on
`z` would touch every `index_at` call and is where a determinism bug
would hide. Integer segment indices of a tiled vec do not need an f64
remainder. The project's `dmath` stays the only float path, and it is
unchanged for every track that is not a circuit.

## Format and back-compat

New layout **format 4**. Old decoders already refuse an unknown format
byte (`CodeError::Format`) instead of guessing, which is what a shared
circuit code should do on an old build.

- Formats 1–3 are written exactly as now. A meadow stays format 1. A
  coast-through-Santorini biome stays format 2. PARIS stays format 3.
  Tests that pin `RIDGE_RUN_BEFORE_BIOMES`, the bundled course codes and
  `hand_made()`'s draft must keep passing with no expected-string edits.
- Format 4 is format 3's body (or format 1's, for a meadow circuit) plus
  a circuit flag and a lap count. One spelling: a point-to-point layout
  is never written as format 4, and format 4 refuses a lap count of 1
  stored as "not a circuit" if we also allow N = 1. Recommend: format 4
  always means a circuit, and the lap count is an integer in `2..=5`.
  One lap is an ordinary layout.
- The lap count **is** part of the layout digest. The biome is not, and
  must stay not. Two lap counts of the same road are different races and
  must not share a ghost key (`Layout::ghost_key` is the digest). A
  point-to-point hash writes nothing new, so every existing digest, stamp
  and ghost key stays byte-identical. Add a test that hashes the bundled
  courses and `hand_made()` before accepting the change.
- `SIM_EPOCH` stays. An epoch bump is for a change that moves an existing
  replay's outcome. Circuit code that only runs when the layout says so
  does not. The determinism corpus (200 generated runs) must print the
  same digest. Do not add circuit runs to that corpus; give them their
  own fixture test so a circuit fix cannot be mistaken for a generator
  change.

## Laps, the line, and checkpoints

One lap is the authored segment list, `n` segments, length `L = n · 4 m`.
The start/finish line is the end of that list, the same place a
point-to-point finish already is (the last checkpoint of the lap). The
car starts at `z = 0`, which is that line, and the first crossing that
counts is the far end of lap 1. Do not fire a gate at `z = 0`.

Tiling `N` laps produces `N · n` segments. Copy objects with
`seg + k·n`. Repeat the lap's checkpoints at `gate + k·n`. The last of
those is the race finish. Crossing an earlier copy is the end of a lap:
the UI reads the lap from how many of those gates have been crossed, and
the race code stays `Phase::Finished` only on the final one.

Timer: repeat the lap's section allotments on every copy, leftover
carrying across the line the way it carries across a gate today. The
solver proves **one lap** (same band rules, `PROOF_RULES` unchanged) and
the race is that proof driven N times. Proving all N laps would multiply
the 60–80 ms proof by N and would still be the same road. Record the
proof against the one-lap road plus the lap count in the stamp input,
not against a different set of timers per lap. If the repeated allotments
differ from `N` copies of the one-lap timers, the stamp is wrong; test
that they are copies.

Best lap is the minimum time between consecutive crossings of the line,
including the start at tick 0 as the beginning of lap 1. Show it on the
results screen next to the race time. Phase 1 does not need to persist
it. The ghost remains the fastest full race (finishing tick and log),
which is what the file format already stores. A separate lap-ghost is a
later file version; do not bump `GHOST_FILE` until then.

Race length: the editor offers 2, 3 or 5 laps, default 3. A generated
run does not grow a lap setting. `race_cap` already lengthens past four
minutes when the tiled finish is beyond 3,840 m, so a long circuit does
not need a new cap. Reject a circuit whose tiled length would exceed
`MAX_SEGMENTS` (2048): 5 laps means a lap of at most 409 segments, about
1.6 km. Document that in the editor when ADD would pass it.

## Anti-shortcut checkpoints

The car cannot leave the polyline. The verge ends in a barrier, speed is
clamped at zero (`Car` sets `v = (v + a·dt).max(0)`), so the brake stops
the car and does not reverse it, and there is no second path. A gate the
driver "misses" cannot be missed except by a bug that teleports `z`.

So v1 should not add an anti-cheat pass. Checkpoints stay what they are:
sector timer gates and splits, repeated per lap by the tiling. A real
shortcut (a cut-through segment, or a 2D position that can cross the
infield) is a different project and would be a `SIM_EPOCH` bump. If that
ever exists, the rule is the usual one: a lap counts only after the
gates have been crossed in order since the previous line, and hitting
the line early does not increment the lap. Not before.

## Replay, ghosts, determinism

- The input log does not gain a lap field. The lap count lives on the
  layout the replay rebuilds. Old logs rebuild old tracks. A circuit's
  run file is the existing custom format: `racer-run 2`, the layout code
  (now format 4), the log. Generated run files stay format 1, byte for
  byte.
- Reconstruction steps until the race is over, as it does now. On a tiled
  track that is the final line. Test a two-lap fixture: the log of a
  finish replays to the same tick and the same `state_hash`, and a log
  that stops between the lines is still `Racing`.
- Ghost key is the layout digest, which includes N. A 3-lap ghost must
  not be offered to the 5-lap race of the same asphalt.
- Determinism risks to avoid: f64 modulo; a backward pass that wraps
  differently per platform; changing `TrafficCar::z_at` for everyone;
  hashing the lap count into point-to-point layouts; letting `index_at`
  on a normal track wrap. The tiled track uses the existing `index_at`,
  which clamps. Add one circuit fixture to a **separate** digest test.
  The 200-run digest must stay `0x4e212342b9780fe7` at epoch 2 (the value
  this tree printed before the backdrop work; re-print it on the change
  and do not bump the epoch if it matches).

## Traffic and the bots

Phase 1 traffic does not circulate. Cars keep `z = z0 + v·t` on the
tiled track, so a car placed in the lap sits in lap 1 only and then
drives into later laps on its own schedule, which is the formula the
bots already solve. That is honest and deterministic. It is also thin:
lap 3 can be empty. Say so in the editor.

Phase 2 circulation is `z` wrapped into the lap **for circuit tracks
only**, in integer decimetres, with a test that a non-circuit car's
`z_at` is bit-identical to today. Wrapping changes where the perfect bot
thinks a car will be, so it belongs with its own tests, not with the
first merge. Do not change the human bot's look-ahead constants.

The join between lap copies is just the next segment. A kink in curvature
or a jump in elevation is a corner or a crest the bots already handle.
`Track::new` integrates pitch from the start, so the second lap's
elevation continues rather than resetting. That is what the driver sees
if the lap does not return to its start height. Fine for the sim.

## Editor, map, UI

- A CIRCUIT control on the draft, next to BIOME. Turning it on sets the
  lap count to 3 and drops nothing about the proof until the road
  changes; the lap count is part of the digest, so changing it **does**
  drop the proof (unlike the biome). Say that in the hint line.
- LAPS steps 2, 3, 5 while CIRCUIT is on. Hidden otherwise.
- No new run tool. The road is still edited as runs.
- The strip chart stays unwrapped. A closure warning is optional and
  cosmetic: sum `curve_milli` and report if the integrated heading is far
  from a full turn, and if the end elevation is far from the start. It
  must not fail `Layout::check`. The sim never required the polyline to
  close, and a pseudo-3D view does not show the gap.
- In a race, the HUD gains `LAP k/N` where the section text can spare a
  few 3×5 glyphs. The finish banner is the one the game already draws,
  on the final line. Intermediate lines reuse the checkpoint gate.
- Results: race time, best lap, and the existing margin. Fork cards and
  the five-track run are unchanged.
- Title, demo and daily stay on generated tracks.

## Saves

No migration of existing files. Old codes decode as now. A circuit is a
new code an old build rejects. Ghost lines stay `racer-ghosts 1`. Run
files of circuits use format 2's `layout` line. Do not write a circuit
into a generated run file.

## Size

No sprites and no audio. The change is a format branch, a tiling
function, a HUD label and editor rows. That is kilobytes on
`libracer_godot.so` and nothing on the engine, against a 5% APK budget
on a ~32 MB package (`docs/perf/size-budget.json`). It should not move
the budget. Do not add a bitmap for the lap counter; the font is already
in the binary.

## Phases

Each phase keeps the determinism digest and the pinned layout codes. No
phase bumps `SIM_EPOCH` unless a point-to-point outcome actually moves,
in which case stop and follow DESIGN §8.3 instead of folding it in.

1. **Format 4, tiling, HUD, editor toggle.** One-lap proof copied N
   times. Traffic not wrapped. Tests: pinned codes and hashes unchanged;
   a two-lap oval fixture finishes on the second line and not the first;
   sector timers repeat; replay `state_hash` matches; changing N changes
   the digest and drops the proof; changing the biome of a circuit does
   not; `MAX_SEGMENTS` refuses 5 laps of a too-long road; the 200-run
   digest matches the epoch. Editor undo of CIRCUIT and LAPS.
2. **Circulating traffic, best lap on the results screen, closure
   warning.** Traffic wrap is circuit-only and tested against the
   non-circuit formula. Best lap is computed, not yet a second ghost.
3. **Lap ghost and persisted best lap**, only with a `GHOST_FILE` bump
   that still reads version 1. Optional shortcuts, only if the road
   grows a real second path; that one is an epoch bump and a new proof
   rule, and it is the first time anti-shortcut gates mean anything.

## Decisions needed

1. Circuits are custom layouts only, never a generated run. Recommended.
2. A circuit is a repeated polyline, not a geometrically closed loop.
   A heading warning is optional and never a proof failure. Recommended.
3. Lap choices are 2, 3 and 5, default 3. One lap stays an ordinary
   layout. Recommended.
4. The timer repeats the lap's sector allotments, and the race still
   fails on time-up. Best lap is shown as well. Recommended over a pure
   time attack with no fail state.
5. The proof is one lap, raced N times. Recommended.
6. The lap count is in the layout digest; the biome stays out.
   Recommended. This is what keeps old stamps valid and stops a 3-lap
   ghost appearing in a 5-lap race.
7. No `SIM_EPOCH` bump while the 200-run digest is unchanged.
   Recommended.
8. Traffic circulates in phase 2, not phase 1. Recommended.
9. Anti-shortcut gates wait until a cut exists. Recommended. The current
   car cannot skip a segment.
10. Format 4, refused by older builds, rather than a flag hidden inside
    format 3 where an old decoder would ignore it and race one lap.
    Recommended.
