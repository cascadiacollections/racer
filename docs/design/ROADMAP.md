# Racer roadmap

Living notes for making racer more fun, more replayable, and ready to ship.
The spec is still [design/DESIGN.md](../../design/DESIGN.md). This file is
the order of work on top of it. Stars, the finish hold, the sound switch,
car colours, the track 1 coach, calm, the gold mark, drift sparks
and the free-run line are in. A finish also names the next car colour.
The rest of the table is not.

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

A clear is 1, 2 or 3 stars. The finish holds them. Sound can be off.
The car can be yellow, white or ice once the stars are banked. Track 1
says how to steer until the first star. CALM, off until a tap, holds
the bats and the low-time colour still. A timed race draws a GOLD mark
on the road at the three-star pace. A drift throws a few yellow pixels
off the rear tyres. A free build's results say the run is 2 tracks and a
full run is 5. A finish names the next car, or the colour this run
just opened. The fork says the same line above the two roads, so
the next track has a reason. The game is still unnamed
(DESIGN §7).
Circuit tracks are a written proposal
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
| 2 | **Finish hold** (done) | S | After a timed finish the stars stay on the road for 0.7 s, then the fork. A tap skips. Time up does not celebrate. The sim has already stopped, so this is not steering latency. The win sting, on the last track, plays over the stars. |
| 3 | **Sound switch** (done) | S | SETTINGS shares one row: SHAKE and SOUND, saved apart. SOUND OFF silences music, the engine and the stings. Shake stays on. The word VIBRATION does not fit a half row at the label size. DEMO stays silent. |
| 4 | **Car colours from stars** (done) | M | The body ramp and the wing plates take a livery. Unlit lamps stay red. Red is the default pixels. Yellow, white and ice unlock at 1, 3 and 6 lifetime stars and are never spent. SETTINGS says RED CAR and a tap takes the next open colour. |
| 5 | **Track 1 coach** (done) | S | Three lines on track 1, one-thumb, until the first star is banked: drag to steer, push up to drift, keep time for stars. Then never again. The DRIFT! banner still marks a corner. |
| 6 | **Calm** (done) | S | SETTINGS, next to the car colour: CALM ON holds the Halloween bats, the low-time colour, DRIFT! and the boost bar still. The number still counts down. Off is the default, so a new install looks as it did. Saved in `calm.txt`. The sim does not read it. |
| 7 | **Gold mark** (done) | S | A timed race draws GOLD and an arrow on the road where a three-star pace would be: it reaches the next gate with the gold margin left, at one speed, from the previous gate. Farther than about 20 m it shows; closer, it is under you and not drawn. It is not a car, not saved, and not a second ghost file. The best-run ghost is unchanged. |
| 8 | **Drift sparks** (done) | S | While the car is drifting, four yellow pixels sit at the rear tyres and step one pixel with the tick. Drawn in the same pass as the smoke. A spin still smokes and does not spark. No new sprite, no sim change. |
| 9 | **Free-run line** (done) | S | The capped results banner says FREE RUN. One line under the seed: 2 FREE TRACKS. A FULL RUN IS 5. RETRY SEED is still the next race. The sim does not read the edition. |
| 10 | **Next car** (done) | S | The results name the next locked colour and the stars it still needs. One star away is yellow. A colour this run opened is drawn twice as tall: NEW YELLOW CAR. Stars are not spent. The sim does not read it. |
| 11 | **Gold ghost** (proposal) | M | A second ghost on the three-star bar, replayed by the existing ghost path and not written into `ghosts.txt`. Not built: a generated track has no saved drive, the prove step drops the log, and searching again when the race starts is the solver on the first frame. The gold mark stays the pace the player sees. See below. |
| 12 | **Next car on the fork** (done) | S | The same sentence as the results, on the fork, above TAP A ROAD. That is the moment a kid picks another road. One star away, or a colour this track opened, is yellow. The cards stop above the line. |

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
  Another epoch's lines stay in the file and count toward the lifetime
  bank (per track, the higher of the two), so a bump never locks a car
  colour again. A ghost carried from another epoch offers the stars its
  drive earns now. DEMO draws the row and does not write the file. A tie
  does not rewrite it.

During the race the row sits under the gate plate: open stars and the
time to hold before the first gate, then the stars locked in by the worst
gate so far and the time the next star still needs. At three stars the
time goes away. The fork says the count, the closest gate, and either
NEW BEST, BEST n STARS, or KEEP … FOR 2 / FOR 3. The results list adds
the stars for each track and a total.

Words travel with the shapes, so the grade is not colour alone.

A timed finish holds those stars on the road for 0.7 s (`CELEBRATE_SECS`).
A new tap opens the fork at once. A free drive, a time up, and the
benchmark (`fixed_forks`) do not hold. Input still reaches the sim in the
same pass that draws the frame. The 200 ms steer ramp is the logged byte
and is unchanged.

## Production checklist

Already in the tree, and worth not breaking:

- [x] Pause, and resume of a race that was backgrounded
- [x] One-thumb controls, saved, with the button scheme still available
- [x] Vibration switch, saved
- [x] Ghost of your best, separate from a free drive
- [x] Daily run, local only
- [x] Contrast of HUD ink checked per biome
- [x] Determinism digest, replays, epoch
- [x] A sim epoch bump keeps the star bank (and so the car colours), and
      carries each ghost that still finishes its road
- [x] No ads, purchases, or accounts
- [x] Internal TestFlight path ([docs/testflight.md](../testflight.md))
- [x] Star targets
- [x] Finish hold, skippable, after the race has stopped
- [x] Sound switch, saved, separate from vibration
- [x] Car colours, saved, unlocked from stars and never spent
- [x] Calm: the season's bats and the low-time colour can hold still
- [x] Gold mark, display only, no ghost-file change
- [x] Free run: the capped results say 2 tracks, and a full run is 5
- [x] Results name the next car colour, and a colour this run opened
- [x] The fork names that colour too, above the two roads

Still open for a store build. None of these are an excuse to add a
backend.

- [ ] A name, and the DESIGN §7 independence list signed off
- [x] A first-minute coach (item 5)
- [ ] iOS screenshots and an age rating; Android already has fastlane text
- [ ] What to Test pasted for each TestFlight build (the command prints it;
      it does not upload it)
- [ ] A pass on a real iPhone of the current build: frame time, thermals,
      the gesture inset, and that resume still returns to the same corner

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

1. **A recorded gold ghost**, still a proposal. It would be a second
   `GhostRun`: loadout, finishing tick, and input log, replayed by the
   code that already drives the player's best, and not written into
   `ghosts.txt`. That does not change the car, the ghost file, or the
   digest. It is not built, because a generated track does not keep a
   drive. The solver drops the perfect log after it proves the timers,
   and that log is faster than the three-star bar. Saving it is a track
   cache change. Searching again when the race starts repeats the solver
   on the frame the car should already be moving. The gold mark is the
   pace on the road until a prove-time log can be kept without that.
2. **A name**, when the words are chosen. Not a patch before that.
