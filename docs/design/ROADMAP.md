# Racer roadmap

Living notes for making racer more fun, more replayable, and ready to ship.
The spec is still [design/DESIGN.md](../../design/DESIGN.md). This file is
the order of work on top of it. Round 1 is the star targets in
`racer-godot` (`stars.rs`). Nothing else here is implemented.

The audience is kids, in short sessions, on a phone. No ads, no purchases,
no accounts, no streaks that punish a missed day, no countdown that hides
the real button. A run is already about five minutes: five tracks of about
a minute, then a fork. Keep that length.

## Pillars

- **Kid-friendly.** One thumb, words a child can read, failure that is
  "try this road again" and not a scolding. Colour is never the only cue.
- **Short sessions.** A track is one sitting. A run is a car ride. Stopping
  mid-race already resumes (`progress.txt`).
- **One more race.** Every finish should leave a reason to press RETRY:
  a star still open, a colour not unlocked yet, a ghost still ahead.
- **Honest roads.** Tracks stay proven by the bots. Presentation may
  celebrate a finish. It may not quietly change the car, the timer or a
  replay. The determinism digest stays `0x4e212342b9780fe7` at the current
  epoch unless a sim change is called out in NOTES.md the way DESIGN §8.3
  says.

## What is already there

A run is five generated tracks against a checkpoint timer. After each
finish the road forks: an easier side or a harder one, each with an
upgrade that stacks. Drift charges a boost. From track 3 some corners
need the boost. Time running out is the only way to lose.

The player already has, in the build on `main`:

- One-thumb steering, with the older buttons and a drawn pad as saved
  settings. Keys and a pad quantise to the same byte.
- Pause, and a mid-race checkpoint that restores the same tick.
- A ghost of the best finish on that track, timed and free drive kept
  apart. RETRY SEED races it.
- A daily run, the same seed for everyone, with tries and a best.
- Juice that is already in: the drift bar, boost flame, tyre smoke, gate
  chime, countdown ticks, spin, win and time-up stings, haptics, biomes
  and the Halloween season.
- A track editor, layout codes, and a shareware cap after track 2.
- Settings for the touch scheme, the pad, and vibration. No volume.

What a child does **not** have yet is a grade. Clearing a track and
scraping it look the same apart from a number of seconds. There is no
mute, no first-race coach, no second car colour, and no moment that
holds on the finish line before the fork. The game is still unnamed
(DESIGN §7). Circuit tracks are a written proposal
([circuit-tracks.md](circuit-tracks.md)), not a build.

## Sizes

- **S** — presentation only. No sim change, no new asset files, tests in
  `racer-godot`. A player can feel it in one track.
- **M** — a new save, a new generated sound, or a careful read of the sim
  that must not enter the state hash. Still no epoch bump.
- **L** — the sim, the track format, or an epoch bump. Circuits are L, and
  they need a yes on [circuit-tracks.md](circuit-tracks.md) before code.

## Order

Do them in this order. Each one is a reason to race again, or a hole a
parent hits on a phone, and none of them need a new track format.

| # | Item | Size | Why this, and why here |
|---|---|---|---|
| 1 | **Star targets** (done, this round) | S | The tightest gate's leftover time becomes 1, 2 or 3 stars. A finish is 1, the track's built-in cushion is 2, that cushion plus 3 seconds is 3. The row is on screen during the race, the fork says what the next star costs, and the best per track is kept. RETRY has a target a child can say out loud. Rules below. |
| 2 | **Finish celebration** | S | The fork already shows the stars, then immediately asks for a road. Hold the finish for about a second: the stars just earned, big, over the road, reusing the chime. No new audio file. The sim has already finished; this only delays the mode change. It is the moment the stars land. |
| 3 | **Mute** | S | Settings has vibration and no volume. A child in a quiet room, or a parent handing over a phone, needs one saved switch that silences music, engine and stings together. Ship this before more juice that makes more sound. |
| 4 | **Car colours from stars** | M | Four body colours from indices the palettes already share (red, yellow, white, the pale ice). Red is free. The others unlock at a lifetime star count and are never spent: unlocking does not take stars away. A small row on the title, saved like the other settings. This is the collection loop across days. Recolour in code; no new sprite sheet. |
| 5 | **Track 1 coach** | S | Three lines, track 1 only, until the first star is banked: drag to steer, push up to drift, keep time for stars. Then stop. The DRIFT! banner already marks a corner. This is the missing first minute. |
| 6 | **Gold-pace ghost** | M | Beside "your best", a ghost that finishes on the three-star bar, display-only like the current ghost. It must not affect the player's race or the determinism digest. Do it after colours so the star rules have been lived with. If the pace cannot be built without changing bot or car code, stop and write the proposal instead. |
| 7 | **Drift sparks** | S | A few yellow pixels at the tyres while drifting, drawn like the smoke that is already there. Felt in a corner, not a new system. After the coach, so track 1 is readable before it gets busier. |

## Star rules

Read off `Race::min_margin` after a timed finish. Not stored in the sim.

- **1 star.** The track was finished. A photo finish (margin 0, phase
  finished) counts. Scraping through is still a clear.
- **2 stars.** Every gate kept at least `required_margin` for that track:
  2.0 s, 1.75 s, 1.5 s, 1.25 s, 1.0 s from track 1 to track 5. That is the
  cushion the solver already asks of a human-like driver, so a careful
  clear gets it and a scrape does not.
- **3 stars.** That cushion plus 3.0 s (5.0 s on track 1, 4.0 s on track 5).
  The perfect bot is asked to finish with 6–18 s left at the *finish*,
  which is often more than the tightest gate, so three stars is a hot lap
  a person can chase.
- **0 stars.** The timer ran out. The results row shows empty stars.
- **No stars.** A free drive. It has no checkpoint timer.
- **Best.** `user://stars.txt`, higher count only, this sim epoch only.
  Another epoch's lines are dropped, the way ghosts are. DEMO draws the
  row and does not write the file. A tie does not rewrite it.

During the race the row sits under the gate plate: open stars and the
time to hold before the first gate, then the stars locked in by the worst
gate so far and the time the next star still needs. At three stars the
time goes away. The fork says the count, the closest gate, and either
NEW BEST, BEST n STARS, or KEEP … FOR 2 / FOR 3. The results list adds
the stars for each track and a total.

Words travel with the shapes, so the grade is not colour alone.

## Production checklist

Already in the tree, and worth not breaking:

- [x] Pause, and resume of a race that was backgrounded
- [x] One-thumb controls, saved, with the button scheme still available
- [x] Vibration switch, saved
- [x] Ghost of your best, separate from a free drive
- [x] Daily run, local only
- [x] Contrast of HUD ink checked per biome
- [x] Determinism digest, replays, epoch
- [x] No ads, purchases, or accounts
- [x] Internal TestFlight path ([docs/testflight.md](../testflight.md))
- [x] Star targets (this round)

Still open for a store build. None of these are an excuse to add a
backend.

- [ ] A name, and the DESIGN §7 independence list signed off
- [ ] Mute (item 3)
- [ ] A first-minute coach (item 5)
- [ ] iOS screenshots and an age rating; Android already has fastlane text
- [ ] What to Test pasted for each TestFlight build (the command prints it;
      it does not upload it)
- [ ] A pass on a real iPhone of the current build: frame time, thermals,
      the gesture inset, and that resume still returns to the same corner
- [ ] Reduce-motion: the season's bats and the low-time flash can hold
      still. S, presentation only
- [ ] The shareware cap explained in one line on its results screen, so a
      free build does not look broken

## Not in this order

- **Circuits.** [circuit-tracks.md](circuit-tracks.md) is the proposal.
  Do not tile laps, bump a layout format, or change checkpoints until
  that note is accepted. Generated runs stay five point-to-point tracks.
- **Leaderboards, verified daily replays, accounts.** DESIGN §1.4 already
  says those need a server. They also fight the "no accounts" rule.
  The daily's local best is the whole feature.
- **Upgrades that can hurt** (DESIGN §4.2). Interesting later, and it
  changes what the solver must prove. Not a fun patch.
- **A second fail state** (health, fuel, a gate the car can skip). The timer is
  the game. Stars grade it; they do not add another way to lose.
- **Anything that moves an existing replay.** If a fun idea needs a
  different car, a different timer or a different track byte, it waits
  for an epoch note. Pick another item.

## Next rounds

1. **Finish celebration** — the stars, big, for a moment on the road
   before the fork.
2. **Mute** — one saved switch in Settings.
3. **Car colours** — unlocked by stars already earned, never spent.
