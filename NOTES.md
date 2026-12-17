# Build notes

Where this build had to decide something the M1 plan did not, or where a
plan number produced a bad result. Numbers that were changed are reported
here rather than quietly retuned.

DESIGN.md is authoritative for mechanics; this file records the why behind
the numbers. "The plan" is the approved M1 plan the first build was written
against.

---

## 1. Gate numbers at the M1 commit

`cargo run --release -p racer-sim --bin batch -- --seeds 200` (K = 16, 16
threads, this machine: AMD Ryzen AI 7 PRO 350):

- 1,800 tracks: 1,009 first draw, 736 later draw, 31 repaired, 24 fallback
  (1.33%, gate ≤ 2%), 0 unvalidated (gate 0).
- Human run failure: 39 of 1,000 holdout runs (3.9%, band 3–15%), lost on
  track index [1, 3, 14, 10, 11].
- Per index (drawn and repaired tracks), perfect bot's time left, min/mean/
  max: 6.9/8.8/11.3, 6.7/9.6/16.4, 6.9/9.2/13.3, 6.6/9.4/13.7, 6.2/9.3/16.8 s
  (band 6–18). Skill gap: means 10.4, 12.4, 11.4, 11.8, 11.7% (band 8–30;
  maxima 14.7–23.5%).
- Drift-required corners on accepted tracks: 1,362 verified, 1,343 first
  time and 19 after tightening; the grip-only bot ran out of time on 202 and
  lost 1.50/2.43/6.11 s (min/mean/max) on the rest; 41 candidates rejected
  for a corner that stayed undemanding.
- Rejected candidates: 1 undrivable, 363 crash-prone, 18 perfect bot failed,
  242 perfect band, 337 skill gap, 41 drift corner, 1,059 margins.
- 35 s wall for the whole batch.

### Validation cost per track

Mean, per accepted track including every rejected candidate before it, on
one thread: 0.43M ticks / 70 ms (index 0, 1 loadout), 0.40M / 70 ms (1, 1),
0.90M / 164 ms (2, 2 loadouts), 1.69M / 321 ms (3, 4), 3.57M / 701 ms (4, 8).
Worst single track 14.5M ticks, 2.7 s. The plan's estimate of ~1.8M ticks a
track holds for one candidate at index 4; candidates that fail cost extra.
K is not reduced in the batch.

On a phone M2 should build both sides of the next fork while the current
track is driven (a minute of wall time for at most ~1.4 s of work here), and
may reduce K on device; the batch is where K's effect is measured.

### Determinism

`cargo run --release -p racer-sim --bin determinism`: 200 runs, 0 replay
divergences, digest `0x4a5c1bcc8fc9fdfb`, identical across runs and with the
process pinned to one core.

## 2. Changed a plan number, with a reason

### Spin: v×0.45 for 60 ticks → v×0.15 for 90 ticks, 8 m/s² drag

At the plan's spin a crash cost 1.5–2 s, inside the margin plus slack, so
a crash almost never lost a run and the human run failure sat near 0%. A
spin now costs 2–4 s, about what an arcade spin-out costs, and a crash on a
later track usually loses it.

### Human lapses: 0.5%/s → 1%/s, plus overcooked corners

The plan's noise (aim σ, onset jitter, 0.5%/s lapses) made a human that is
consistent to a few tenths of a second and almost never crashes on an
accepted track. Two changes give it a person's tail: lapses twice as often,
and *overcooking*: each corner, with 4% chance per trial, it carries 15% too
much speed in and runs wide. Both are constants in `bot/human.rs`, for M2
playtests to set.

### Human caution: 0.85 of grip, as planned; braking planned at 60%

Kept. A more cautious human (0.8) widened the skill gap and cut rejections
but dropped the run failure to 1.8%.

### Human sees traffic to `min(120 m, sight)`, not `min(1.2 s·v, 120 m, sight)`

With the plan's look-ahead applied to traffic, the human closing at
25–30 m/s on a slow car had under two seconds to change lanes and hit
traffic in most trials on some tracks. That calibrated a crash *into* the
timer. A car on a straight is visible far beyond the bend-planning horizon,
so the 1.2 s rule now applies to the road only.

### Steering: PD → cascaded with a capped sideways speed

The plan says PD. With 150 ms of delay a PD lane change into the outside of
a bend overshot into the posts there. The outer loop now asks for a capped
sideways speed (3.5 m/s human, 4.5 m/s perfect) and the inner loop for the
acceleration to reach it. Still quantised to seven levels with hysteresis.

### Calibration on the *weakest* reachable loadout

The plan says "p75 split (base loadout for that index)". Every reachable
loadout at index ≥ 1 already holds that track's own upgrade, so there is no
upgrade-free car to calibrate on. The timer is calibrated on the loadout the
perfect bot is slowest on, so every other loadout has at least the time the
weakest needs; verification still covers them all. Slack is 0.5 s; the
cumulative allotment is rounded *up* to the quarter second.

### Reachable loadouts: at most 8, not 16

A track's own upgrade comes with it, so track `(i, b)` is met with
`2^(i−1)` loadouts at most (1, 1, 2, 4, 8).

### Crash-prone tracks are rejected

Not in the plan. If more than a quarter of the 16 calibration trials hit
something, the p75 would include a crash and the timer would be generous
around a flaw. Such tracks are redrawn.

### Fallback bends at most 15 milliradians a segment (270 m radius)

With 66 (a 60 m radius) the engine-upgraded car's corners bound, the human
overcooked them, and the fallback itself sometimes failed the floor. At 15 no
corner binds for any loadout, so the fallback is flat out and always passes.

### Drift-corner timing window

The plan says the grip-only perfect bot must "fail or lose ≥ 1.5 s". The
loss is measured from 30 segments before the corner to 40 after it, so the
braking for it and the boost out of it both count; "fail" is running out of
time before the corner is through.

### Perfect bot: beam search over drift only

The plan beam-searches drift and lane choices. With traffic on a closed-form
schedule the earliest-clear lane is known exactly, so lanes are chosen
greedily; the beam (width 4) covers drift per corner. Searching lanes too
would multiply the cost for little.

### Batch: five holdout runs per run seed

200 runs gave a failure estimate too noisy to gate on (± ~1.2 points at
3%); 1,000 runs (five per seed, cheap next to building the tracks) steady it.

### Ported code, trimmed

`dmath.rs` lost Salt Line's artillery angle grid (`dir_from_ticks`,
`angle_ticks_from_dir`) and its rstest cases; the crate's only dev
dependencies are proptest and insta.

## 3. Open tuning concerns

- **The run-failure floor is the tight gate.** 3.9% against a 3% floor.
  The per-track floor selects against failure: a track must keep the margin
  in 15 of 16 trials on *every* reachable loadout (128 trials at index 4),
  so a track with a 3% per-drive failure passes about half the time, and
  accepted tracks fail rarely. Stronger loadouts also bank time across a
  track, since allotments are cumulative and set for the weakest. Tightening
  calibration does not help: slack 0.25 s, or 0.4 s rounded to the nearest
  quarter, moved the failure rate by at most 0.3 points while fallbacks rose
  to 3.5–4%. Only a fallible human moves it. If a sim change trips this
  gate, re-centre it with playtest data (M2) rather than add noise.
- **Rejection rate.** 44% of first draws fail a gate; the commonest
  causes are margins (a fallible human on a track with one bad spot), the
  skill gap below 8% and crash-prone spots. The generator could aim better
  (fewer post-lined carousels, more crests on easy tracks) to spend less
  time redrawing.
  Surveyed on December 3, 2026 (`survey`, below): see "What first draws
  fail on".
- **Human fidelity** (plan risk): aim σ, delay, lapses and overcooking are
  guesses until M2 playtests on the Pixel, A16 and tablet.
- **Skill gap sits low in its band** (means 10–12%). The band could be
  re-centred once real players set the human bot's numbers.
- **Upgrades only help.** The weakest-loadout calibration assumes nothing
  is ever worse than base; upgrades that trade (§4.2) will need a
  per-upgrade report and maybe per-loadout calibration.

### What first draws fail on (2026-12-03)

`cargo run --release -p racer-sim --bin survey -- draws|hits|losses` looks
at first draws, before the ladder hides them. Over 400 run seeds (3,600
tracks), 58% of first draws pass; margins reject 21%, the skill gap 8%,
crash-prone 7%, the perfect band 6%. By track: 76% pass on the first, 86 to
90% on the second, 56 to 65% on the third, 47 to 48% on the fourth, 37% and
20% on the two sides of the last.

- **Margins are the drift corner and the loadout count, not the hazards.**
  Without a drift-required corner 2% of draws fail margins; with one, 25%;
  with two, 35%. The floor asks 15 of 16 on every reachable loadout (8 by
  the last track), and the bot loses half a second or more to its own
  median somewhere on about one drive in ten: lapses on plain straights
  alone are a third of that. No placement rule moves this much.
- **What the bot hits**, per placement per drive: a rock on a straight
  4.6% (7% on a straight under 20 segments, on a narrowed one, or straight
  after a hairpin), a rock on a dip 3.1%, posts outside a drift corner
  3.8%, a post row on a straight 1.0% (2.2% after a crest), posts outside
  a hairpin 0.6%, an S-bend 0.1%, a traffic car 0.9%.
- **Tried, 200-seed batch each, and not kept:**

  | | first draws | fallbacks | ticks per track | human run failure |
  |---|---:|---:|---:|---:|
  | main | 1015 / 1800 | 22 (1.22%) | 1.46M | 3.8% |
  | no rock or post row on a short or narrowed straight, after a hairpin, a drift corner or a crest | 1047 | 16 (0.89%) | 1.42M | 3.2% |
  | that, and a drift corner's posts 2 m out instead of 1 | 1047 | 19 (1.06%) | 1.43M | 3.2% |
  | that, and no posts at a drift corner | 1113 | 7 (0.39%) | 1.29M | **2.8%, under the 3% floor** |

  The first two buy 3% more first draws and take the run-failure gate from
  3.8% to 3.2%, against a floor of 3: not worth a sim epoch. Moving the
  posts out does nothing (a drift runs wider than 2 m). Taking them away is
  the one change that matters (a third of the fallbacks, 12% fewer ticks),
  and it trips the gate this section already calls the tight one. It is the
  change to make when playtest data re-centres that floor, not before.

## 4. M2a renderer (feature/renderer)

Measured on the Pixel 10 (57220DLCR001SH), release export with
`--features profiling`, DEMO driving, 80 two-second windows: raster (paint
the canvas and lay out its buttons) mean 0.48 ms, worst window p95
0.74 ms; whole `process` (sim ticks and the bot included) mean 2.0 ms;
frames 16.67 ms, 60.0 fps, vsync-bound. Both sides of every fork were
built before DEMO reached the fork.

Decisions the plan left open:

- **Camera**: 8 m up, 5 m back, focal 60 px; the horizon follows from
  the car (14 rows above the HUD), so a taller phone shows more sky
  rather than a smaller car. Hills are drawn at twice their height
  (`Camera::hills`): at true scale the sim's 5-10 m hills flattened into a
  few rows and crests did not read. Presentation only.
- **Touch**: a finger on L or R that slides onto the other re-binds (one
  thumb steers); everything else is Salt Line's capture on down.
- **Palette**: a new sixteen-colour road palette, not Salt Line's.
- **Keystore**: there is no `~/.android/debug.keystore` here; the
  Justfile falls back to the editor's
  `~/.local/share/godot/keystores/debug.keystore`.

---

## Sim epochs

`SIM_EPOCH` (src/lib.rs) names the digest over the pinned track digests
(`tests/snapshots.rs`) and the golden-run corpus (`tests/golden_runs.txt`);
`tests/golden_runs.rs` fails if the sim's outcomes move without a bump. When
it fails: bump `SIM_EPOCH`, regenerate the corpus
(`cargo test -p racer-sim --test golden_runs -- --ignored regenerate`),
append `(epoch, digest)` to `EPOCHS` (never edit an entry that has reached
`main`), and add a line here. Stars and ghosts carry across it ("Across an
epoch", below); saved runs, the checkpoint, the daily record and the track
cache do not.

- **Epoch 1:** the first M1 sim. Epoch digest: `0x7038998bdfbbe7ab`.
- **Epoch 2:** the drift-corner test times the corner it claims to test.
  Epoch digest: `0x47fb6d4a4a467568`. Saved runs, ghosts and the track
  cache from epoch 1 do not replay; the daily record resets with them.
- **Epoch 3:** a road that narrows under the car sweeps it inward at
  `NARROW_PUSH` instead of moving it to the new barrier in one tick
  (below). Epoch digest: `0xfb3b257358e15dea`. Saved runs, ghosts and the
  track cache from epoch 2 do not replay; the daily record resets with
  them.

## The narrowing barrier (epoch 3, 2026-12-05)

The barrier stands 5 m past the road's edge, so where the road narrows it
moves in. A car out past the new barrier was put on it in one tick: up to
1.5 m sideways at a generated narrows (half width 6 m to 4.5 m), up to
5 m at the widest step a layout allows (8 m to 3 m). Found in the
2026-12-05 bug hunt (#83); the owner decided the same day to fix it.

The rule (`Car::step`): on the side where the car was already past the
barrier at the start of the tick, the barrier this tick stands where the
car was, moved in by at most `NARROW_PUSH · DT` (12 m/s, 0.1 m a tick),
and never further in than the road's own barrier. So the car is swept in
over 15 ticks at a generated narrows and 50 at the widest step. While it
is swept it is in contact, with exactly the barrier's semantics: outward
sideways speed zeroed, `BARRIER_DRAG` scrubbed each tick, and a drifting
car spins (the one barrier contact with a sound, `Sfx::Spin`; there is
none for the push itself). A car steering inward faster than the push
leaves the barrier on its own. Nowhere else does the barrier change: a
car inside it at the start of a tick meets the same barrier as before.

**What moved.** Nothing the bots drive. The golden runs, the pinned track
digests, the determinism digest (`0x4e212342b9780fe7`, 200 runs, 431,715
logged inputs, 0 divergences) and every `batch --seeds 200` number are
unchanged: no human or perfect bot is ever out past a narrowed barrier.
`survey draws|hits|losses` prints the same tables. A player on the verge
can be, so logs from epoch 2 may replay differently, and the epoch is
bumped. The corpus could not see the change, so the epoch digest now also
folds in four scripted races on hand-built narrows (`golden_runs.rs`,
`scripted_hashes`): full lock to the barrier, then coasting, or steering
in, through 12 → 9 m and 16 → 6 m steps. A test holds them to meeting the
push. The bundled courses re-prove to the same timers; only their stamps
moved.

## Drift-corner timing (epoch 2)

The two-bot test (DESIGN §2.5) is "lose at least 1.5 s over this corner, or
run out of time before the corner is through", measured from 30 segments
before it to 40 after. Two mistakes in that measurement:

- A grip-only timeout anywhere on the track was credited to every later
  drift corner the bot never reached. On a sample of 24 seeds, 12 accepted
  drift tracks carried a corner the grip bot had not entered. The corner
  shipped as proven.
- The window was allowed to end in the runoff past the finish line. Those
  segments are never driven, so both traces missed the end and the loss
  read as zero. A corner that really cost the 1.5 s could fail, and the
  ladder would repair or redraw a track it should have kept. Seed 2's hard
  final fork was one: it is now the second fresh draw instead of a repair.

The window now ends at the finish line. "Ran out of time" counts only when
the timed grip run entered that corner's window and did not clear it. When
the timed run dies before a window, the loss is measured on a second
grip-only drive whose allotments cannot expire before the race cap; the bot
does not read the timer, so that drive is the timed one continued. A corner
the grip bot still never reaches fails the draft. Corners that were driven
and are short of 1.5 s are tightened, as before.

`cargo run -p racer-sim --bin batch -- --seeds 200` after the change (K = 16,
4 threads):

- 1,800 tracks: 1,015 first draw, 732 later draw, 31 repaired, 22 fallback
  (1.22%, gate ≤ 2%), 0 unvalidated. Epoch 1 was 1,009 / 736 / 31 / 24
  (1.33%).
- Human run failure: 38 of 1,000 holdout runs (3.8%, band 3–15%; epoch 1
  was 3.9%), lost on track index [1, 3, 14, 10, 10].
- Drift-required corners on accepted tracks: 1,365 verified, 1,342 first
  time and 23 after tightening. The grip-only bot ran out of time inside
  the window on 74 (epoch 1 reported 202, counting timeouts that happened
  before the corner) and lost 1.50/2.46/6.11 s (min/mean/max) on the rest.
  11 candidates rejected for a corner that stayed undemanding (epoch 1: 41).
- The four bundled courses re-prove to the same timers. Only their stamps
  moved, because the stamp carries the epoch. `MADE_IN` stays 1: the
  recipes fork epoch 1's roads.

Pinned track digests are unchanged except seed 2, track 4 branch 1.
The determinism corpus (200 runs, 431,715 logged inputs, 0 replay
divergences) now hashes to `0x4e212342b9780fe7`. Epoch 1's was
`0x4a5c1bcc8fc9fdfb`. The cross-platform job compares platforms with each
other and does not pin this value.

## Device power and 120 Hz (2026-10-18)

- `addons/device_power` is vendored from the godot-device-power v0.1.0 release
  zip (see its `UPSTREAM.md`); `godot/platform_services.gd` passes
  `DevicePower.recommended_fps_cap()` to `Racer.set_platform_fps_cap`, and the
  race runs at `tighter_cap(project, platform)`; menus still idle at 30.
- The Android export is now a Gradle build so the addon's Kotlin plugin is
  bundled: run `just android-template` once (unpacks Godot's
  `android_source.zip` into the untracked `android/build`).
- Its `Surface.setFrameRate` vote lifts Android's 60 fps default for games.
  Pixel 10 (Android 16), release + profiling, DEMO: charger 120.0 fps
  (8.33 ms, p95 8.33), panel 120 Hz; `dumpsys battery unplug` 60.0 fps with the
  panel at 60 Hz; Severe heat 30 fps, back to 120 after the 30 s cool-down.
  Frame work 2.6 ms mean, ~5 ms p95: inside the 8.3 ms budget at 120.
- The Gradle APK is 76 MB: the official engine library is stored
  uncompressed (71 MB). Salt Line's stripped engine template (about 23 MB) is
  the fix (since done: docs/godot-templates.md).

## Steering ramp and the gesture inset (2026-10-18)

- Keys and touch buttons no longer jump to full lock: `input::SteerRamp`,
  stepped per sim tick, holds level 1 for 10 ticks and level 2 for 14 more,
  reaching full lock at 200 ms; releasing or reversing restarts it. The stick
  is not ramped. The shaped byte is what the sim and replays see. Values are a
  first guess from the M2a note (full lock reached the verge in ~1.5 s at
  150 km/h); tune by feel.
- On phones the controls sit above Android's gesture area: the node passes
  the larger of the display's bottom safe-area gap and 32 dp (Pixel 10: 84 px
  = 14 buffer rows) as `Intents::bottom_inset`; `Layout::with_inset` lifts the
  pad's buttons (capped at `INSET_MAX` = 16 rows, the road gives up the rows)
  and the full-screen screens place things from `Layout::bottom()`. Desktop
  has no inset.

## Determinism on the phone (2026-10-18)

`just android-digest` (ported from Salt Line) cross-compiles the
`determinism` bin for arm64, runs it on the attached phone through
`tools/android_digest.sh`, and fails unless its digest equals the host's.
Pixel 10 (Tensor G5, Android 16): `0x4a5c1bcc8fc9fdfb` over 200 runs and
432,547 logged inputs, 0 replay divergences: identical to Linux, macOS and
Windows. CI cannot run an arm64 phone; the `sim-android` job runs the same corpus
on an x86_64 Android emulator (API 35, aosp_atd) and the `determinism` job
requires its digest to match the OS matrix.

## Playtest capture (2026-10-18)

The bot's numbers (reaction, noise, the 3–15% run-failure band) are guesses
until compared with real drivers. Every player run that ends (won, out of
time, quit from pause, or left by Back at a fork; never DEMO) is saved as a
run file
(`replay::encode_run`: epoch, ending, seed, the input log) to the app's
external files directory, `.../files/Documents/runs/` on Android, from
`OS.get_system_dir(SYSTEM_DIR_DOCUMENTS, false)` (no permission, adb-readable),
`user://runs` elsewhere. `just pull-runs` copies them off the phone and runs
`playstats`: per track, the player's time, closest margin, spins and
time-outs next to 16 holdout human-bot drives of the same track and loadout,
then a per-index summary. A quit's last track is shown but not counted (its
replay runs on past the quit). Files from another epoch are skipped.

Gotcha: `JavaClassWrapper` rejects `null` for a `String` parameter (only
object parameters take `null`), so `getExternalFilesDir(null)` matched no
method and, in a release export, silently returned null.

## CI Android dev builds (2026-10-18)

`ci.yml`'s `android` job exports the release APK (arm64, Gradle, stripped
engine) on every pull request and push to main, checks that its manifest
registers `org.godotengine.plugin.v2.DevicePowerAndroid` and uploads it as
the `dist-android` artifact. On main, `dev release` replaces the rolling
`dev` prerelease ("Development build (<sha>)") with `Racer-android-arm64.apk`
and `SHA256SUMS`, attested (`gh attestation verify`). versionName is
`0.1.0-dev.<run number>`, versionCode the run number, so dev builds upgrade
each other with `adb install -r` as long as the key stays the same.

- **Engine**: main runs `prepare-android --require`, so a stale lock fails
  the build; pull requests warn and fall back to the official engine.
  `vars.STRIPPED_ENGINE=off` forces the official engine everywhere.
- **Signing**: main uses the release key from the `ANDROID_RELEASE_KEYSTORE`
  (or `_BASE64`), `ANDROID_RELEASE_KEYSTORE_PASSWORD` and
  `ANDROID_RELEASE_KEY_ALIAS` secrets (repository or `release` environment)
  when all are set; otherwise `ANDROID_DEBUG_KEYSTORE` (base64), otherwise a
  throwaway key per run. The release notes say which. Changing key, or
  going between a CI build and a local `just android` build (different debug
  keys), needs an uninstall, which deletes saved runs.

## README and project page (2026-10-18)

- `site/` is a one-page project site and a licenses page, modelled on Salt
  Line's. Its game images are the renderer's golden frames, painted by
  `tools/build_site.py` (standard library only: it runs
  `dump_golden_frames` and writes indexed PNG files in the 16 colours, failing
  on any other colour), so the page follows the renderer without screenshots.
  The README's three captures (`docs/screens/`) are Pixel 10 screenshots
  scaled to 2x the buffer.
- `pages.yml` builds the site on pull requests and `main` pushes that touch it
  and uploads it as the `site` artifact. Deploying is off while the game is
  unnamed: enable Pages with GitHub Actions as the source and set the
  repository variable `PAGES_DEPLOY=on` to publish.
- `LICENSE` (MIT, matching `license = "MIT"` in Cargo.toml) and
  `third_party/` (Godot, gdext, glam, libc notices) were added for the
  licenses page.

## Sound and music (2026-10-18)

- Every sound is generated by `tools/gen_audio.py` (after Salt Line's:
  standard library only, no samples) into `art/audio/*.wav`, 16-bit mono:
  effects at 22,050 Hz, the title music at 16,000 Hz. It uses only exact
  float arithmetic (its own sine and exp series, not libm), so `just
  check-audio` (CI's hygiene job) can demand byte-identical output;
  `just gen-audio` rewrites them. About 780 KB in all, 512 KB of it the music.
- Loops (engine 0.5 s, tyres 0.6 s, music 16 s: eight bars at 120 bpm, Am F C
  G) carry a RIFF `smpl` forward loop over the whole file, which Godot's
  default import ("Detect From WAV") turns into `LOOP_FORWARD`, so the
  `.import` files keep their defaults. Tones fit whole cycles in the loop;
  noise is folded with an equal-power crossfade.
- The core decides (`audio.rs`, engine-free, tested): one-shots from what
  changed between sim ticks (a gate, a boost by tier, a spin, each of the last
  five timer seconds, time up, the win; clicks for menu choices) as
  `Effect::Sound`; the engine (pitch and volume from speed, lifted by a boost)
  and the screech (volume from slip while drifting) as `Effect::Loops`, eased
  in and out at 8 and 6 per second and sent at most 30 times a second; the
  title music (`Effect::Music`) on the title and while the first track builds,
  never while racing. Pause, the fork, results and the title fade the loops
  out; focus loss cuts them. DEMO asks for nothing.
- Levels and the sounds themselves are first guesses made without a speaker:
  listen on the Pixel (phone speaker especially: the engine's 80 Hz
  fundamental leans on its harmonics there).
- A headless `godot --quit-after` run reports an `AudioStreamPlaybackWAV`
  leaked at exit while the music plays; a bare GDScript player does the same,
  so it is Godot's dummy audio driver at quit, not the game.

## Ghost of your best run, and RETRY SEED (2026-10-18)

- A track is its key `(run_seed, index, branch)`, so a ghost can only exist on
  a track the player has finished before: in practice a retry. RETRY SEED on
  the results screen (Up then confirm, or the button) starts the same seed
  again; the cached tracks start it at once. `Game::start_seed` is the hook a
  daily seed will use. A retry's run file is `run-<seed>-<n>.txt`, so it no
  longer overwrites the first attempt's.
- `racer_sim::ghost`: when the player (never DEMO) finishes a track, the race's
  own log, the loadout and the finishing tick go to a `GhostStore` if faster
  than the stored best (a tie keeps the old one); the adapter writes it to
  `user://ghosts/ghosts.txt` (app-private, not the runs directory) via a
  temporary file and a rename. Format: a `racer-ghosts 1` header, then one
  `g <epoch> <seed 0x…> <index> <branch> <stacks> <ticks> v1 <log…>` line per
  key (`<stacks>` one digit per upgrade, `Upgrade::ALL` order). Lines from
  another `SIM_EPOCH` and lines that do not parse are dropped.
- Racing a track with a stored best runs a second `Race` (`GhostRun`) one tick
  per player tick, fed exactly as `replay::feed` would. It is replayed in full
  once first and refused unless it finishes on its stored tick, which also
  gives its gate splits up front for the HUD's `GHOST +1.2S` (green when
  ahead, red behind, two seconds after each gate). It only reads the player's
  race; `a_ghost_never_changes_the_players_run` compares state hashes every
  frame with and without one.
- Drawn as a pale (ICE/WATER/WHITE) traffic-sized car with every other pixel
  cleared in a checkerboard, placed through the same projection as roadside
  sprites: depth-sorted, crest-clipped, gone behind the camera and once it
  has finished. It is true to scale, so a ghost more than ~15 m ahead is a
  few pixels; if that reads too faintly on the phone, an outline or a
  marker over it is the next step. Golden frame `ghost_ahead` added; the
  `time_up` screen digest moved for the new button; no other golden changed.

## Layouts, Phase 1 (2026-10-18)

DESIGN §9. Data model, fork from seed, prove/stamp/verify, `RL`/`RD`
codes, four bundled courses, `just layout …`, `--racer-layout`. No editor
UI.

- **Nothing generated moved.** `solver::validate`'s body became
  `solver::check` (one pass, returning `WeakDrift` for the ladder to
  tighten) so layouts prove with the same code; the ladder calls it exactly
  as before. Golden runs pass unchanged, no `SIM_EPOCH` bump, and the
  determinism digest is still `0x4a5c1bcc8fc9fdfb` (200 runs, 432,547
  inputs, 0 divergences). `RunState` gained an unhashed `tracks` count
  (`TRACKS`, or 1 for `RunState::single`); no golden frame moved.
- **Custom-race rules**: base loadout, 1.5 s margin, default effort,
  strict bands, no repairs. `just layout survey --seeds 50` (the batch's
  seed schedule, 450 forks): 50/50, 96/100, 88/100, 89/100, 71/100 prove by
  track index (87% overall). Failures: margins 30, skill gap 17, perfect
  band 7, crash-prone 2. A 2.0 s margin would fail more of the hard tracks;
  1.0 s would let a layout's timer bite less than a run's middle track.
- **Prove cost**, this machine (Ryzen AI 7 PRO 350), release, one prove at
  a time: 56–81 ms for eleven forks across all five indices (about 0.35M
  ticks each); the bundled courses verify in 59–77 ms. With 16 proves in
  parallel the median is 108 ms (p95 138). Cheap enough that the dev flag
  re-proves every code it loads; on a phone it wants the builder thread.
- **Code sizes**: draft codes median 553 characters (p95 678, max 788),
  share codes median 572 (max 814) over the 450 forks; the bundled courses
  548–646; the pinned hand-made 240-segment layout 95. Most of a code is
  the curve and pitch channels (smoothstep bends and bump hills: second
  differences win on hills, first on bends, chosen per channel).
- **Bundled courses** (forks of small seeds, chosen for variety and a pass
  under the custom rules, then tuned): FIRST LIGHT (3/0/0, puddle), RIDGE
  RUN (5/2/1), GRAVEL PASS (7/3/0, gravel on the drift corner), LONG DUSK
  (8/4/0, one car fewer); perfect bot leaves 10.0, 9.6, 8.8 and 8.4 s.
  Remake with the ignored `layout::bundled::tests::print_codes`.
- `--racer-layout` checked headless on desktop: a share code and a layout
  file start the race (`proven: timed (verified)` / `unproven: free drive`),
  garbage leaves the title with a warning. The import step left
  `project.godot` unchanged (its stray `.import` files for docs/site images
  were deleted, not committed).
- `_typos.toml` ignores quoted base32 runs of 30+ characters (the codes).

## Track editor, Phase 2 (2026-10-18)

DESIGN §9.11 (the editor), §9.4 (length-scaled proof rules), §9.6 (run
file format 2).

- **Nothing generated moved.** The perfect-bot band became a field of
  `solver::Rules` (generated rules set `PERFECT_LEFT`), and the race cap
  became `race::race_cap` (four minutes unless the finish is past 3,840 m,
  which no generated track reaches). Golden runs pass unchanged, no
  `SIM_EPOCH` bump, the determinism digest is still `0x4a5c1bcc8fc9fdfb`
  (200 runs, 432,547 inputs, 0 divergences) and `batch --seeds 200` prints
  the same numbers as before (1,009 first draw, 24 fallback, 3.9% human run
  failure).
- **Long layouts.** Three generated first tracks end to end (7.6 km, eight
  gates) failed `PerfectBand(2500)` under the fixed 6–18 s band; two end to
  end (5.1 km) left 13–16 s and passed. With the band's top edge scaled by
  length (`perfect_band`) the 7.6 km layout proves (tested), in about
  130 ms on this machine (release, one thread). `PROOF_RULES` is 2; the
  bundled courses were restamped (only their stamps and checksums changed:
  same timers), and a Phase 1 stamp reads `Stale` and re-proves to the same
  timers (tested with FIRST LIGHT's Phase 1 code).
- **Run file format 2** carries a custom race's layout code; generated runs
  are still format 1 byte for byte. `playstats` reads both and replays
  custom races on their own track (tested end to end through the binary).
- **Golden screens.** `title` (TRACKS beside DEMO), `paused` (FORK TRACK)
  and `time_up` (FORK TRACK and the SEED line) moved; `racing_start` and
  `fork` did not; eight editor screens were added (`tracks`,
  `editor_bend`, `editor_proving`, `editor_failed`, `editor_menu`,
  `editor_save`, `editor_name`, `editor_seed`). The render goldens
  (`golden_frames`) are unchanged. `dump_screens` writes them all to
  `target/frames/screen_*.ppm`.
- **Desktop check.** `cargo build -p racer-godot`, a headless import and a
  300-frame headless run start clean (the known exit-time audio leak
  aside); `git diff project.godot` is empty after the import (its stray
  `.import` files for docs/site images were deleted again). The editor's
  input and drawing are covered engine-free; it has not been tried on the
  Pixel yet, nor the Android clipboard.
- **Gotchas.** Crockford base32 reads `O`, `I` and `L` as digits, so the
  word "origin" is a valid run of code characters: the paste search stops
  a code at a line starting `origin` or `#`, and tries shorter cuts at each
  space or line break so words after a code are not swallowed. A prefix
  inside a word (`HARD`, `WORLD`) does not start a candidate.

## Biomes (2026-10-18)

DESIGN §5.1. MEADOW, COAST, ALPINE, DESERT DUSK, NIGHT CITY: track index
order, so every run (and DEMO) shows all five, meadow first.

- **Nothing simulated moved.** The biome is a field on `Layout` only, out
  of `Layout::hash` and the stamp; generation draws nothing for it. No
  `SIM_EPOCH` bump; the determinism digest is still `0x4a5c1bcc8fc9fdfb`
  (200 runs, 432,547 inputs, 0 divergences); golden runs pass unchanged.
- **Codes.** A meadow writes format 1 exactly as before (the pinned draft
  and FIRST LIGHT are byte for byte the same); other biomes write format
  2 (+3 bits, at most one more character). RIDGE RUN's pre-biome code is
  pinned in the tests: it reads as a meadow, still `Proven`; repainted in
  any biome it keeps its digest, stamp and standing. RIDGE RUN, GRAVEL
  PASS and LONG DUSK now carry ALPINE, DESERT DUSK and NIGHT CITY (their
  forks' indices): their codes changed in the format byte and the last
  few characters only, same timers and stamps, verified by `just layout
  bundled`.
- **Palette mechanism.** The buffer is RGBA, not indexed, so the canvas
  holds the 16-entry table it converts indices through; the road view
  sets the biome's each frame, everything else the meadow's. Only six
  scenery indices change per biome, so the HUD strip and pad are pixel
  for pixel the meadow's (tested).
- **Raster cost**, desktop (this machine, release, 180x360 racing frame,
  4000 frames, `raster_bench`): before 223 us; after MEADOW 235, COAST
  223, ALPINE 247, DESERT DUSK 83, NIGHT CITY 105 us. The clouds are most
  of a daylight frame (per-pixel ellipse tests on cloud rows, and a Vec per
  sky row); the new layers cost little. Bounding each cloud row's x range
  is the obvious win if the Pixel's 0.8 ms needs trimming.
- **Golden frames.** The seven render goldens (all meadow) are unchanged;
  `biome_coast`, `biome_alpine`, `biome_desert` and `biome_night` were
  added (the showcase's run-up, scrolled). Screens: `title` (biome name
  under the tagline), `fork` (each card names the next road's biome) and
  `editor_menu` (the BIOME item; the menu is now 11 items, six rows)
  moved; no other screen did.
- **Desktop check.** Headless import and a 300-frame run start clean (the
  known exit-time leak aside); `git diff project.godot` empty, stray
  `.import` files deleted. Not tried on the Pixel: how the night and the
  desert read on the phone's panel, and whether the alpine peaks' shaded
  faces look busy at that size, are the things to look at.

## Procedural sprites (2026-10-18)

DESIGN §5 (Sprites). The placeholder art is replaced; every sprite is still
drawn in code at startup, nothing is scaled or rotated at draw time.

- **Nothing simulated moved.** Presentation only: no `SIM_EPOCH` bump; the
  determinism digest is still `0x4a5c1bcc8fc9fdfb` (200 runs, 432,547
  events, 0 divergences). A traffic car's look is a hash of its start, lane
  and speed; its footprint is the sim's, as are every post's and rock's.
- **Solid models** (`sprites/solid.rs`): convex faces, orthographic, a
  z-buffer, pixel centres sampled; lit from the upper left onto short
  palette ramps with a checkerboard between steps; an ink outline, ink
  creases where one part stands in front of another, an ink-checkerboard
  ground shadow. The player's car is a low chase view: 20 px/m from
  0.21 rad (12°, far gentler than the road camera's ~58° at the car),
  heights ×0.75 and the picture squashed ×0.72, so it is wide and low
  (about 43×19 px with its shadow) and its tail fills it; the spin's turns
  are drawn smaller (14 px/m) from 0.45 rad so side-on it is not half the
  road wide. Lean turns the body 0.07/0.14 rad, a drift 0.3. Traffic and
  the ghost are drawn at each scale step from `pitch_at(scale)`, the
  camera's true angle at that depth capped at the same 0.21 rad, so every
  car shows its tail under a thin band of roof. A first cut drew the
  player from 0.45 rad: it read as a tall van seen from above and hid
  road. Traffic's three smallest
  steps (2, 3, 5 px wide) are hand-drawn maps per kind: a renderer's
  sampling loses the tail lamps at that size.
- **Frames**: 15 poses (straight, lean 1/2 each way, drift L/R, 8 spin
  turns) × lamps off/lit; `car_frame` leans one step below full lock and
  two at it, and turns a spin through 1.5 turns, fast then slowing, the
  other way when sliding left. Smoke (4 puff sizes) and the boost flame (2
  flickers) are placed at each frame's tyre and pipe points.
- **Ghost**: the player's car in ICE/WATER/WHITE, body checkerboarded,
  dark parts and a white outline solid; past ~15 m (scale under 3 px/m) a
  7×5 marker floats over it, only while some of it shows over the road.
  Owner feedback was that it went faint past ~15 m; check on the Pixel.
- **Cost**, this machine (release): `Art::new` 6.5 ms once at startup
  (`art_build_cost`; ~60 ms in a debug build, so tests share one
  `Art::shared`), 123,765 bytes of sprites. `raster_bench` before → after
  (µs per 180×360 frame): MEADOW 232 → 229, COAST 223 → 223, ALPINE 245 →
  244, DESERT 83 → 83, NIGHT 105 → 105. `Canvas::blit` now clips columns
  once and writes rows directly (the first, bigger car cost ~15 µs a frame
  through per-pixel `put`).
- **Golden frames.** Every render golden moved (`sweep_mid_curve`,
  `hairpin_entry`, `crest_climbing`, `crest_over`, `hazards`,
  `drift_corner_signed`, `ghost_ahead`, `biome_coast`, `biome_alpine`,
  `biome_desert`, `biome_night`); added `ghost_10m`, `ghost_20m`,
  `ghost_40m`, `gate_ahead`, `finish_ahead`. Screens `title`,
  `racing_start` and `paused` moved (they show the road); no other screen
  did. `dump_sprite_sheet` writes every sprite to
  `target/frames/sprite_sheet.ppm`. Site images regenerated; the favicon
  crop is centred on the (now wider) car.
- **Desktop check.** Headless import and a 300-frame run start clean (the
  known exit-time leak aside); `git diff project.godot` empty, stray
  `.import` files deleted. Not tried on a phone.

## Daily run, two builders and the track store (2026-10-19)

- DAILY on the title (DESIGN §1.4): the seed is `mix64` of a tag and the UTC
  day, as in Salt Line; the title shows the date and today's best, results
  show the date, the try and the best; `daily.txt` keeps them; run files gain
  a `daily <date>` line. DEMO never touches it (tested).
- Prebuild: with the title up, the day's nine tracks are prefetched; the
  builder now runs two workers (requests jump ahead of prefetches) and keeps
  built tracks in `user://tracks` (digest-checked, epoch-keyed, LRU of 64),
  so DAILY starts at once and a fork's two roads build in parallel.
- No sim change: golden runs, batch numbers and the determinism digest
  (`0x4a5c1bcc8fc9fdfb`) are unchanged. Golden screens: `title` moved (the
  DAILY button), `title_daily` is new.


## Halloween season (2026-10-19)

DESIGN §5.2. `racer_godot::season`: a `Season` with a calendar window
(HALLOWEEN, October 19 to November 1 inclusive, every year), judged by the
daily's UTC day (`Intents::today`); `--racer-season halloween|none` forces
it. In season every biome is painted as its twin (`Look`): PUMPKIN PATCH,
GHOST COVE, HAUNTED PINES, BLOOD MOON MESA, MONSTER CITY.

- **Nothing simulated moved.** The season lives in the Godot crate only and
  is stored nowhere (not in layouts, codes, stamps, ghosts, `daily.txt` or
  run files); a layout's biome shows as its twin in season. No `SIM_EPOCH`
  bump; the determinism digest is still `0x4a5c1bcc8fc9fdfb` (200 runs,
  432,547 events, 0 divergences); golden runs pass unchanged; no sim file
  was touched.
- **Art.** Each twin is a `biome_palette` table (only the six scenery
  indices change; tested against its biome's table index by index) plus
  its own layers in `scenery.rs`: a moon each (a low harvest moon, a pale
  one, a cold one, a huge red one, a greenish one), a shipwreck and fog
  bands, dead pines in mist, black mesas with a red rim, orange windows
  (red and yellow side by side), a crooked tower. Five 7×3 two-frame bats
  drift at half the sky's parallax and flap on `Game::anim()` (the app
  clock, 30 steps a second), never the race tick. Roadside: posts become
  jack-o'-lanterns on stakes, rocks pumpkins or a gravestone and cross,
  flora scarecrows (one in three a dead tree), dead trees, dead pines,
  withered cacti with a crow, green street lights: the same sprite sizes,
  so the sim's footprints are untouched. The ghost-ahead HUD ink in a twin
  is ICE (contrast-tested like the biomes').
- **Title and forks.** HAPPY HALLOWEEN on an ink plate between two
  jack-o'-lanterns (their faces go dark for a frame now and then), the
  rolling road and its name as twins; fork cards name the twin.
- **Raster cost**, this machine (release, 180×360, 4000 frames,
  `raster_bench`): MEADOW 102.5 → PUMPKIN PATCH 38.7 µs, COAST 89.4 →
  GHOST COVE 36.7, ALPINE 97.9 → HAUNTED PINES 43.8, DESERT DUSK 34.0 →
  BLOOD MOON MESA 36.7, NIGHT CITY 42.7 → MONSTER CITY 44.2. Twins have
  no clouds (the daylight biomes' main cost); the moons, mist, tower and
  bats add a few µs at most.
- **Golden frames.** No existing digest moved (the harness passes no day
  and no season). Added `twin_pumpkin_patch`, `twin_ghost_cove`,
  `twin_haunted_pines`, `twin_blood_moon_mesa`, `twin_monster_city` (the
  biome scenes with the season on, bats mid-flight) and the screen
  `title_halloween` (2026-10-19, the season taken from the day). The
  `title_daily` golden is on that same day, so it now pins the season off
  with the flag's override to keep its digest.
- **Site.** `tools/build_site.py` now reads every palette in palette.rs and
  holds each frame to one of them (writing each PNG with that frame's
  table; composites merge tables); new `biomes.png`, `twins.png` and
  screen images (title, daily title, Halloween title, TRACKS, editor).
  The page gains a Halloween section and a section on what shipped since
  it was written (daily, ghosts, the editor and codes, biomes, sound,
  sprites). `pages.yml`'s path filters follow the sprites directory,
  scenery, season and screens.
- **Audio.** `tools/gen_audio.py` makes five more files, all original:
  `music_halloween` (19.2 s loop, 100 bpm, eight bars of D minor at
  12 kHz: a theremin-like lead with 5.5 Hz vibrato, a triangle bass
  plodding in quarters, a tubular bell on bars 1 and 5; smpl loop like
  the title's), `chime_halloween` (two bell strikes a tritone apart,
  slightly detuned), `time_up_halloween` (a theremin falling two octaves
  over a low bell), `win_halloween` (a D minor organ arpeggio onto a held
  D major chord) and `ambient_halloween` (3 s of swaying band-passed wind
  and a faint moan at 11 kHz, crossfaded into a loop). 40 + 62 + 75 + 66
  + 461 KB = 704 KB. `audio.rs`: `Sfx::seasonal` swaps the chime, time up
  and win in season; `Effect::Music` now names a `Tune` (title or
  Halloween); the mixer eases the ambient loop to 0.5 while racing in
  season, under the engine. Tested: season on gives the Halloween tune
  and stingers and the wind while racing; season off is unchanged; DEMO
  is silent either way. The node loads the extra players. `.import`
  files are Godot's defaults. Levels and sounds are first guesses made
  without a speaker: they need ears.
- Not tried on a phone: whether the bats read at the Pixel's density and
  how dark the twins' night skies look on its panel.

## Direct to screen and the A16 profile (2026-10-22)

Galaxy A16 5G (SM-A166U1, Exynos 1330, Mali-G68 MP2, 1080×2340 at 90 Hz,
Android 16), on AC, thermal status 0. Release + `--features profiling`
exports of the pinned stripped engine (4.7.2), installed as a separate
`com.cascadiacollections.racer.profile` package so the phone's own install was
not touched, `--racer-profile-seed=7` (Halloween season, PUMPKIN PATCH),
80 s captures alternating baseline and candidate, track 1 segments 20–400
(about 3,600 frames each), as in #23.

**Where the time goes** (baseline, per frame; the frame budget is 11.1 ms):

- `process` 1.03 ms: texture upload 0.56 ms (`Image::set_data` and
  `ImageTexture::update`, which re-specifies the texture with
  `glTexImage2D`; the Mali driver then converts the 280 KB from linear to its
  block layout on the CPU), raster 0.39 ms, sim, bot and the rest about
  0.09 ms.
- simpleperf, GL thread: `Racer::process` 31% of its cycles (raster 12%,
  upload 10% plus 3% building the `PackedByteArray`), the rest is the engine
  and the driver: `eglSwapBuffers` 25%, `glFenceSync` flushes 9%, the copy
  pass's `glDrawArrays` 16%.
- GPU: about 79% busy at about 330 MHz. The Compatibility renderer drew the
  canvas into a 1080×2340 render target, then copied that to the screen: two
  full-screen passes for one scaled 180×390 texture.
- Memory: PSS 166 MB, of which graphics 91 MB.
- Startup (`am start -W` TotalTime, warm install): 290–340 ms.
- Track builds (the `batch` bin on the phone, one thread, 8 seeds × 9
  tracks): 291 ms mean, 1.74 s max; track 5 730 ms mean (tablet 2.0 s). The
  daily's 9-track prebuild is a few seconds on two workers.
- Determinism: `0x4a5c1bcc8fc9fdfb` on the phone, equal to the host.
- Pacing: 90.0 fps; 0–2 latches per 30 s more than 1.5 vsyncs apart and
  none over 2.5 (SurfaceFlinger `setLatchTime` intervals), the same with the
  change.

**Change.** The root viewport renders straight into the window
(`RenderingServer::viewport_set_render_direct_to_screen`), dropping the
render target and the copy pass. Godot 4.7.2's direct path draws upside down
and ignores the letterbox margin (its canvas `glViewport` starts at 0,0), so
the node mirrors its one texture in `draw` and uses the direct path only
while the stretched canvas has no margin (`Window::get_final_transform`
origin at zero, rechecked when the window or buffer changes). Android only.
Letterboxed screens keep the copy: checked on the A16 at `wm size 1080x2424`
(direct off, picture identical to the baseline's, 12-row bars).

| A16, 7 runs each (mean) | Baseline | Direct | Change |
| --- | ---: | ---: | ---: |
| Frame interval | 11.112 ms | 11.113 ms | none (90.0 fps) |
| GPU busy × clock | 263 MHz | 218 MHz | −17% |
| GPU busy / clock | 79% / 332 MHz | 71% / 308 MHz | |
| PSS | 166 MB | 126 MB | −40 MB (−24%) |
| Graphics memory | 91 MB | 58 MB | −33 MB |
| Raster mean | 0.386 ms | 0.389 ms | none |
| Upload mean (3 runs) | 0.561 ms | 0.652 ms | +0.09 ms |
| `process` mean | 1.031 ms | 1.117 ms | +0.09 ms |
| `process` p95 (window mean) | 1.26 ms | 1.49 ms | +0.23 ms |

The upload takes longer in wall time because the CPU runs slower, not because
it does more: in Perfetto (3 captures each; one baseline capture with a
busy phone left out) the GL thread ran on the big cores throughout, at a
mean 615–726 MHz against 827–941 MHz on the baseline, with about 17% fewer
frequency-weighted cycles per frame (the whole app about 13%); system-wide,
big-cluster cycles fell from about 0.74 to 0.46 G/s. `eglSwapBuffers` now
blocks longer (3.2 ms mean, was 1.2) because the window buffer is the only
target; display latching is unchanged.

Tried and dropped: two textures uploaded in turn (so an upload never
re-specifies the texture the GPU may still read) cut the upload by about
0.02 ms, inside the noise. Uploading palette indices (8-bit, a quarter of
the bytes and of the driver's conversion) with a palette-lookup canvas
shader came later: "Palette-index upload" below.

## Cheaper proofs (2026-11-25)

DESIGN §2.4. The solver proves the same tracks to the same timers in about
a third less time. Nothing a proof decides moved: the 40-seed batch report
(every rung, failure, band, margin and drift check), the bundled courses,
`layout survey` and the determinism digest are identical before and after;
only tick counts and milliseconds differ.

**Where the time went** (callgrind, `batch --seeds 2`, one thread): the
perfect bot's drift search 52%, human trials 46%. Per tick: building the
obstacle list 21%, `floor` 9.5% (a library call on x86-64 without SSE4.1,
several times a tick through `Track::index_at`), the human's look-ahead
taking one square root per segment in view.

**Fewer ticks.**

- A track met with one loadout (indices 0 and 1, and every layout) no
  longer sends the perfect bot out to pick the weakest of one.
- With several, the weakest loadout's drift search is kept
  (`calibrate::Weakest`). The bot never reads the timer, so a timer changes
  a search only by stopping one of its drives. `perfect::Envelope` records
  how late the search's drives reached each gate; when the calibrated
  timer would have stopped none of them, the ceiling check drives the kept
  plan on the timed track instead of searching again. Otherwise it
  searches as before.
- The beam search re-planned the speed profile for the grip branch of
  every corner, which is the plan it already had.
- A calibration that fails now reports the ticks it spent (it reported
  none; the weakest-loadout search used to hide that).

**Cheaper ticks**, each the same arithmetic on the same bits:

- `index_at` truncates instead of calling `floor` (tested against the old
  form at every segment edge, NaN, the infinities and past 2⁶³).
- `Track` keeps each segment's shape, each object and each traffic car's
  schedule as floats (`Shape`, `Placed`, `Lane`), so the car, the race and
  the bots divide nothing per tick.
- The human's look-ahead takes the lowest `limit² + 2·decel·d` and one
  root: the square root is exactly rounded, hence monotonic, so the root
  of the lowest is the lowest root.

**Result** (4-core x86-64 cloud container, release):

| | Before | After |
|---|---|---|
| `batch --seeds 6 --threads 1` | 9.15 s | 5.8 s (−36%) |
| Batch, 40 seeds: mean per track | 164 ms, 1.65M ticks | 106 ms, 1.55M ticks |
| Batch, 40 seeds: slowest track | 1,183 ms | 724 ms |
| Track index 0 / 4, mean | 38 / 406 ms | 23 / 268 ms |
| `layout survey --seeds 6`, prove median / max | 36 / 72 ms | 21 / 39 ms |

Not measured on a phone. arm64 has a `floor` instruction, so expect less
there from that item; the rest is architecture-neutral.

Not done: the drive after a drift search repeats the winning branch's
drive whenever no later choice reached back past the car (about a ninth
of a search), but keeping a trace per branch costs about what it saves.
The human trials of one loadout are independent and would thread, but the
batch and the builders already run one proof per core.

## Palette-index upload (2026-12-01, #44)

The frame is now uploaded as palette indices: the canvas keeps one byte a
pixel (it only ever drew the sixteen palette colours, DESIGN §5), the
texture is `R8`, and the node draws it through a canvas shader that looks
each index up in a 16-colour uniform. The palette is set on the material
only when it changes (a biome or a season). The frame is a quarter of the
bytes, and the driver's linear-to-block conversion on Mali converts a
quarter as much. Writes in the rasteriser are a byte, not four.
`Canvas::set_palette` now recolours what is already painted (only indices
are kept); a frame sets one palette anyway, and the sprite sheet, the one
place that mixed palettes on a canvas, draws each row on its own canvas.
`Canvas::digest` hashes the expanded RGBA, so every golden digest is
unchanged.

Correctness: on the tablet, a screenshot of the race had only palette
colours (14 of the 16 on screen, no off-palette pixel among 1.4 M). On
the desktop (Radeon 860M, GL), Movie Maker frames (`--write-movie
--fixed-fps 30`, 150 frames of `--racer-bench`) are identical to the
baseline's, pixel for pixel, outside the debug overlay's text.

Measured on a Lenovo Tab (TB336FU: MediaTek mt6835, Mali-G57, 1600×2560
at 90 Hz, Android 16; landscape, so the system letterboxes the portrait
game), then on the Galaxy A16 (below). Release +
`--features profiling` exports of the stripped engine as a separate
`com.cascadiacollections.racer.profile` package, `--racer-profile-seed=7`,
80 s runs alternating baseline (main 0a8f282) and candidate, 4 each, every
two-second racing window (the seed drives both the same way). Thermal
status 0 throughout; on USB power with the battery at 9–14% and charging.

| Tablet, 4 runs each (mean) | Baseline | Indices | Change |
| --- | ---: | ---: | ---: |
| Upload mean | 0.349 ms | 0.206 ms | −41% |
| Upload p95 (window mean) | 0.430 ms | 0.250 ms | −42% |
| Raster mean | 0.815 ms | 0.782 ms | −4% |
| `process` mean | 1.240 ms | 1.065 ms | −14% |
| `process` p95 (window mean) | 1.400 ms | 1.193 ms | −15% |
| App CPU (`/proc` utime+stime) | 51.6% of a core | 50.2% | −1.4 points |
| Frame interval | 11.131 ms | 11.129 ms | none (90 fps) |
| PSS | 222 MB | 217 MB | noise |

Every candidate run beat every baseline run on upload and `process`.

The same A/B on the Galaxy A16 (SM-A166U1, the floor), against the same
main, on USB power at 100% battery, thermal status 0 throughout:

| A16, 4 runs each (mean) | Baseline | Indices | Change |
| --- | ---: | ---: | ---: |
| Upload mean | 0.661 ms | 0.478 ms | −28% |
| Upload p95 (window mean) | 0.914 ms | 0.622 ms | −32% |
| Raster mean | 0.906 ms | 0.883 ms | −3% |
| `process` mean | 1.662 ms | 1.459 ms | −12% |
| `process` p95 (window mean) | 1.949 ms | 1.640 ms | −16% |
| App CPU (`/proc` utime+stime) | 62.2% of a core | 62.7% | noise |
| Frame interval | 11.111 ms | 11.113 ms | none (90 fps) |
| PSS | 144.8 MB | 139.3 MB | −5.5 MB |

Again every candidate run beat every baseline run on upload and `process`.
Not measured: GPU time (the tablet's GPU counters need root). The shader adds
one array lookup to the pass that already sampled the texture. iOS has not
run this yet.

## The upload, profiled and trimmed (2026-12-02, #67)

A simpleperf profile of the A16's GL thread while racing
(`just android-simpleperf record`, the build of #66): drawing the road in
software is 23% of it and the swap 14%. The upload is about a tenth: the
driver converting the 70 KB of indices to its block layout 5.3%,
`glTexImage2D` itself 3.6%, and about 4% making a new `PackedByteArray`
every frame (allocated, zeroed, filled, freed).

- **Kept:** the indices are copied into one of two buffers filled in turn,
  so an update allocates nothing and never writes into the buffer the
  image still holds; and the node is asked to draw again only when a
  texture is made or the picture is flipped, not after every update in
  place. A16, 4 interleaved 80 s runs a build: upload 0.466 → 0.413 ms
  (ranges 0.438–0.483 and 0.409–0.418), `process` 1.421 → 1.400 ms, app
  CPU the same (62.5% and 62.6% of a core). On the desktop, 150 Movie
  Maker frames of `--racer-bench` are identical to main's.
- **Rejected: thirteen 32-row strips,** each its own texture, sending only
  the strips whose bytes changed (#67 as first written). Slower than the
  one texture: upload 0.482 → 0.513 ms, `process` +3%, app CPU 62.9% →
  65.7%. Every strip is a draw call every frame, and the road crosses
  several.
- **Rejected: a whole-frame texture with five bands over it** (Salt Line's
  scheme, with the buffers above). A racing frame changes only about 53 of
  390 rows, nearly all the road's, so the bands send about 28 KB where the
  whole frame is 70 KB. In the same three-way run: upload 0.445 ms,
  `process` 1.429 ms, CPU 63.0%. Better than main on upload, worse than
  the buffers alone on everything: at 70 KB the bytes saved are worth less
  than the extra draws and the comparison. Counted on the GL thread it was
  even with main (2.28M instructions a frame against 2.29M).

So for this frame the upload is nearly all fixed cost, and what is left to
take is in `render::road` and the swap.

## The sky kept between frames (2026-12-02, #69)

With the upload at its floor, `render::road` was 23% of the A16's GL
thread. Timing its parts on the desktop put most of a race frame's raster
behind the road, not in it: the sky's dithered gradient and the clouds
(every pixel of a cloud's rows tested against its blobs) were over half,
the horizon's backdrop most of the rest, and the road's own rows a
twentieth.

None of that depends on where the car is: only on the look, the horizon,
the view's size and `bg_shift`, which stands still on a straight. So
`render::Sky` keeps it. The gradient and the clouds (one period wide) are
drawn once for a horizon and width; the sky's rows are composed from them,
with the backdrop over them, only when the look or `bg_shift` changes; and
each frame copies the rows the road leaves showing. The backdrop is drawn
as if every row above the horizon were sky: it paints sky rows only and
never reads the canvas, so a row a rising road hides is just not copied.
What moves by itself (a twin's bats) is still drawn each frame
(`scenery::backdrop_moving`).

- **Exactness.** The golden digests are unchanged. A test holds the kept
  sky against the old drawing, row by row and pixel by pixel, over 1200
  frames (every look, a few hundred of them cloudy) in which the scroll creeps, jumps and wraps, the look and the
  view's height change, and the road rises over the horizon (it fails
  within 60 frames if the look is left out of the key). 150 Movie Maker
  frames of `--racer-bench` on the desktop are identical to main's.
- **Desktop** (`raster_bench`, per frame): Meadow 158 → 16–24 µs (it varied between runs), Coast 122 →
  14, Alpine 133 → 17, Desert 36 → 12, Night 48 → 14, and the five twins
  40–49 → 13–15.
- **A16**, 4 interleaved 80 s runs a build, no range overlapping: raster
  0.870 → 0.278 ms; `process` 1.370 → 0.783 ms and its p95 1.550 →
  0.974 ms; app CPU 62.1% → 57.1% of a core. The sky and clouds alone
  (before the backdrop was kept too) gave 0.884 → 0.300 ms raster and
  1.390 → 0.807 ms `process` in their own run: the backdrop adds little on
  PUMPKIN PATCH, the profiling seed's track, and more where it is busier.
- **Not done:** keeping the pad and the HUD's fixed parts. Once the sky was
  kept they timed at 1.3 and 1.0 µs of a 21 µs frame on the desktop.

What is left of the raster is the view's projection, the road's rows, the
sprites and the scroll's recomposition on a bend (the work that was always
done, on the hidden rows too, plus a copy of the view), a few microseconds
each on the desktop.

**The swap is at its floor (#70).** With the raster small, `eglSwapBuffers`
is 18% of the GL thread while racing, and about three quarters of that is
`Surface::queueBuffer`: Android queueing the frame, a fixed cost for each
frame presented. The direct-to-screen path is taken and one quad is all
the driver draws. Still screens are already capped at `frame::IDLE_FPS`,
and a swap with nothing behind it costs about 7M cycles a second there,
well under 1% of a core. Godot's low-processor mode could remove that, but
it redraws only when the engine thinks something changed, and the frame's
texture is updated in place without asking the node to draw again (#67):
not worth the risk of a screen that does not refresh.

## The engine's upload, patched (2026-12-03)

After #66 and #67 the upload was one `texture_2d_update` of a 70 KB R8
image a frame, and "mostly fixed cost". The fixed cost is the engine's:
`TextureStorage::_texture_set_data` ends in `glTexImage2D`, which gives the
texture new storage on every call, so Mali allocated and freed a texture's
worth of memory each frame. `tools/godot_patches/0001` makes an update of an
uncompressed 2D texture whose storage already has the image's size, format
and mipmap count go through `glTexSubImage2D` instead
(docs/godot-templates.md, "Patches").

Galaxy A16, the same game build on the pinned engine and on the patched
one (the unpatched local build is the pinned engine byte for byte), four
alternating 80 s racing runs each:

| ms a frame | pinned | patched | |
| --- | ---: | ---: | ---: |
| upload, mean | 0.400 | 0.263 | −34% |
| upload, p95 | 0.505 | 0.333 | −34% |
| `process`, mean | 0.769 | 0.640 | −17% |
| `process`, p95 | 0.958 | 0.811 | −15% |
| raster | 0.271 | 0.277 | |

Every patched run beat every pinned run on all four. Whole-process CPU did
not move outside its spread (56.7% to 56.3% of a core, runs 55.1 to 57.1),
and neither did memory: the gain is time on the drawing thread, which is
where a late frame comes from.

Not checked: any GPU but the A16's Mali-G57. racer has no check that the
screen shows the bytes it drew; Salt Line's profiling build does, and the
same patch passes it there on the same phone, in all three scenes.

## A check that the screen is what was drawn (2026-12-03)

The engine patch above changed how every frame reaches the GPU and racer
had no way to say the picture was still right; it leaned on Salt Line's
check. The profiling build now has its own (`profiling::GpuCheck`,
`--racer-gpu-check`, `just android-profile run --gpu-check`): after each
drawn racing frame it reads the viewport back and every pixel must be the
palette colour of the index under it. Two scenes of 900 frames, the
profiling seed by day and in the Halloween season.

- **What it covers.** The upload, the palette shader (an index is a byte
  read as a float and rounded; a colour is a uniform written to an 8-bit
  target) and nearest scaling to the window. A pixel centre within 1/256
  of a pixel of a texel edge is skipped, as in Salt Line after its S24
  finding; at a phone's whole-number scales none is.
- **What it does not.** The direct-to-screen path leaves no image to read,
  so the check turns it off and reads the ordinary viewport. The mirrored
  draw that path needs is not checked; getting it wrong is a picture
  upside down, which nobody needs a tool to see.
- **It fails when it should.** With the shader made to paint the top fifth
  of the screen red, all 900 frames failed with the first wrong pixels
  listed. A first try at breaking it (one index in one corner) passed,
  because no pixel there had that index: a pass says the frames drawn
  were right, not that every index was exercised.
- **Results.** Desktop radeonsi and a Pixel 10 (PowerVR D-Series DX, a
  whole 6x scale) on the pinned engine with the texture patch: exact on
  all 1800 frames each.
- **The args file.** A file adb writes into the app's external directory
  is the shell user's, and on Android 17 the app could not read it until
  it was made world-readable; the runner does that.

## What Salt Line's December 2026 profiling passes do and do not carry over

Salt Line took three steps on the same A16 after this (its NOTES §11):
tracking written columns as tiles, keeping unchanged strips of its overlay
from frame to frame, and sending a small inset of a strip instead of the
strip. All three rest on most of its frame not changing from one frame to
the next. Here the road moves every frame and the whole 180×390 index
frame goes up each time (70 KB at one byte a pixel; #67 measured strips
and bands as no better). None of the three ports as it is. The idea
behind them does, one level up: what does not depend on the car is drawn
once and kept (the sky, above).

What does carry over:

- **The measuring.** `just android-simpleperf stat|record`
  (`tools/android_simpleperf.py`, shared with Salt Line) counts the GL
  thread's instructions and cycles and profiles it by function, without
  root. The simpleperf figures above were taken by hand the same way; the
  tool records how (attach with `--app`; name the game's frames from an
  unstripped library of the same build).
- **Which number to trust.** Instructions per frame barely vary between
  runs, so they settle a change to the amount of work. A change to memory
  traffic (fewer bytes cleared, compared or copied) moves cycles and time
  far more than instructions: Salt Line's kept strips cut `process` time
  22% for 4% fewer instructions. Read all three before calling a change
  good or bad.
- **Look at the tail, not only the mean.** That same change first made the
  slowest twentieth of frames slower while the mean fell, because frames
  that changed everything paid for the bookkeeping on top of the drawing.
  The `racer-prof` lines print p95 beside the mean for this reason.
- **Small per-call arithmetic adds up.** Three integer divisions for each
  small drawing call were a visible share of a pass on the A16's little
  cores; a table or a shift removed them. `raster.rs` here indexes rows
  directly and has no such bookkeeping, so there is nothing to fix now, but
  it is the first thing to check if per-call tracking is ever added.

## Haptics (2026-12-03)

The race is felt where it is heard. `haptics.rs` maps a one-shot sound to a
pulse (gate 20 ms at 0.35, mini boost 40 ms at 0.5, super boost 90 ms at
0.8, spin 220 ms at full, time up 350 ms at 0.7, win 160 ms at 0.6); menu
clicks and the countdown ticks have none. A frame sends only its strongest
pulse, because a new pulse cuts the last one off. DEMO is silent and so is
not felt.

- **Where it goes.** The phone (`Input.vibrate_handheld`, with amplitude)
  on Android and iOS; the pad (`Input.start_joy_vibration`) when a pad
  button was the last thing pressed and no key or finger has been since.
  A keyboard on a desktop gets nothing.
- **Setting.** SETTINGS has VIBRATION ON/OFF, saved as `haptics.txt` (`on`
  or `off`) in the user data directory; a missing file is on. Turning it on
  plays the super boost pulse as a sample.
- **Permission.** The three Android presets ask for `VIBRATE`, a normal
  permission with no prompt. Without it the call does nothing.
- **Not part of the sim.** Pulses are effects derived from sounds, so they
  touch neither the epoch nor a replay.
- **Checked on the Pixel 10** (Android 17) through `dumpsys
  vibrator_manager`: the sample (90 ms, 0.80), a gate (20 ms, 0.35) and time
  up (350 ms, 0.70) were each played with the amplitude asked for. How they
  feel in the hand has not been judged, and the boost, spin and win pulses,
  the pad path and iOS have not been run on hardware. The numbers above are
  first guesses.
- **Open.** Hitting the barrier without drifting makes no sound, so it is
  not felt either; it may deserve both.

## Timed and free-drive ghosts (2026-12-05)

A timed race and a free drive of the same course shared one ghost, so a
faster free drive replaced the timed best, and then failed to finish
under the timer (`GhostRun::new` refuses it) and showed in no timed race.
The owner decided on 2026-12-05 to keep a ghost per mode.

- `racer_sim::ghost::Mode` (`Timed`, `Free`); the store is keyed by
  `(TrackKey, Mode)`. A race's mode is `Mode::of_track`: timed on a track
  with a timer (every generated track, a proven layout), free otherwise.
  A race shows and offers only its own mode's ghost.
- Ghost file version 2 (`GHOST_FILE`): `racer-ghosts 2`, and each line
  carries the mode after the branch:
  `g <epoch> <seed 0x…> <index> <branch> <timed|free> <stacks> <ticks> v1 <log…>`.
  A version 1 file (no mode) is still read, every ghost as timed, and is
  written back as version 2 at the next save. A version 1 line in a
  version 2 file, or the reverse, does not parse and is dropped like any
  bad line (`classify` reports it `Recovered` or `Damaged`). In practice
  epoch 3 drops every epoch 2 ghost anyway; the migration is for the rule.

## Star targets (2026-12-14)

A clear and a scrape used to look the same apart from the seconds left at
the tightest gate. That margin is now 1, 2 or 3 stars, drawn and saved in
`racer-godot` (`stars.rs`, `docs/design/ROADMAP.md`). The sim does not read
it.

- 1 star is any finish, including a photo finish (margin 0, phase
  finished). 2 stars is `required_margin` for that track (2.0 s down to
  1.0 s). 3 stars is that plus 3.0 s. Time up is 0. A free drive is not
  scored.
- The best per track key is `user://stars.txt` (`racer-stars 1`), higher
  only, this sim epoch only. A tie does not rewrite the file. DEMO draws
  the row and does not save. A damaged line is kept aside and the lines
  that parsed are written back, the same rule as the ghost file.
- No epoch bump. The 200-run digest stays `0x4e212342b9780fe7`.

## Finish hold and the sound switch (2026-12-14)

A touch is sampled in the same `process` that steps the sim and draws.
The 200 ms steer ramp is that logged byte. Neither moved.

A timed finish keeps the stars on the road for 0.7 s (`CELEBRATE_SECS`),
then the fork or the results. A new tap skips the hold. Time up, a free
drive, and `--racer-bench` (`fixed_forks`) do not hold. The win sting on
the last track plays when the hold starts, not again when it ends.

SOUND ON / SOUND OFF sits beside SHAKE ON / SHAKE OFF on one row, so
the 320-tall buffer still clears DONE. The plates are half a row and the
labels are drawn at 2×, which is why the shake side does not say
VIBRATION. `sound.txt` is `on` or `off`; missing is on.
Off silences music, the engine and the stings. Vibration is unchanged.
DEMO stays silent, and still does not pulse.

Car colours waited. The body ramp, the unlit lamps and the wing plates
all use red, so a recolour has to be a ramp on the model. A blit that
rewrites every red pixel would recolour the brake lights too.

## Car colours (2026-12-14)

The body ramp and the wing plates take a livery. Red is the same ramp as
before, so the default car's pixels do not move. Unlit lamps and the brake
glow stay red. Yellow, white and ice unlock at 1, 3 and 6 lifetime stars
(`Book::earned`, the sum of the bests). The stars are not spent. SETTINGS
shows RED CAR, YELLOW CAR, WHITE CAR or ICE CAR; a tap takes the next
colour the book has opened. `livery.txt` is that word. A saved colour the
book has not earned is red. The sim does not read it. The digest stays
`0x4e212342b9780fe7`.

## Track 1 coach (2026-12-14)

Three lines on the first track of a timed run, one-thumb only, until
`Book::earned` is at least one: DRAG TO STEER, PUSH UP TO DRIFT, KEEP
TIME FOR STARS. Then never again, including a later run's track 1.
Drawn after the sim step, so it is not a frame of input delay. DEMO,
the button scheme, a pause, and the finish hold do not show it. The
digest stays `0x4e212342b9780fe7`.

## Calm (2026-12-14)

SETTINGS has CALM next to the car colour. Off is the default, so the
bats still flap and a low timer still flips red. On holds both still:
the presentation clock passed to the bats and the jack-o'-lanterns is
0, and the time colour, DRIFT! and the boost bar stop flashing. The
number still counts down. `calm.txt` is `on` or `off`.
A missing file is off. The sim does not read it. Input is still sampled
in the same pass that steps the race. The digest stays
`0x4e212342b9780fe7`.

## Gold mark (2026-12-14)

A timed race draws the word GOLD and the ghost's arrow on the road
centre, at the three-star pace for the leg in progress. The mark leaves
the previous gate with the car and reaches the next gate with
`gold_ticks` still on the timer, at one speed. It is not drawn once it
is within about 20 m, which is under the car. It is not a car, it is
not stepped, and it is not written into `ghosts.txt`. A free drive has
none. The best-run ghost is unchanged. The digest stays
`0x4e212342b9780fe7`.

## Drift sparks (2026-12-14)

While the car is drifting, four yellow pixels are drawn at the rear
tyres, one step out from the smoke, and they step with the tick. A spin
still smokes and does not spark. They are painted in the same pass as
the car, after the sim step, so they are not a frame of input delay.
No new sprite. The sim does not read them. The digest stays
`0x4e212342b9780fe7`.

## Free run (2026-12-14)

A shareware run that stops at its cap says FREE RUN, not SHAREWARE END.
One line under the seed: `2 FREE TRACKS. A FULL RUN IS 5.` RETRY SEED
stays, so the two tracks can be raced again for stars. The edition is
not in the sim. The digest stays `0x4e212342b9780fe7`.

## Next car (2026-12-14)

The results name the next locked colour and how many lifetime stars it
still needs: `2 MORE FOR A WHITE CAR`. One star away is yellow. A colour
this run opened is drawn twice as tall, in yellow: `NEW YELLOW CAR`.
The count is the bank at the start of the run against the bank now.
Stars are not spent. A resumed run counts from the bank as it is, so it
does not announce a colour opened before the save. DEMO does not show
it. The sim does not read it. The digest stays `0x4e212342b9780fe7`.

## Next car on the fork (2026-12-14)

The fork says the same next-car line as the results, above TAP A ROAD.
A colour the track just opened, or one star away, is yellow. The road
cards stop above the line. A recorded gold ghost is not in this build:
there is no drive to replay that is the three-star bar, and making one
at the start of the race is the solver again. The gold mark stays.
The digest stays `0x4e212342b9780fe7`.

## Paste and layout-flag bounds (2026-12-15)

A fuzz round on the readers of codes, run files, ghosts and saves (every
`fuzz/` target five minutes) found nothing in the decoders. Reading the
paths around them found one: PASTE CODE searched pasted text in time
cubic in its length. Every `RL` or `RD` that starts a word begins a
candidate that runs to the end of the text, and every space in it is one
more full decode, so 8 KB of `RL RL RL …` took 10 s in a debug build
and the 512 KB the paste accepts would have taken days, all on the main
thread. Two quadratic parts beside it: a line break in a candidate
lower-cased the rest of the text, and each start searched the whole rest
for the other prefix, so 512 KB of `RLRLRL…` (one start, the rest inside a
word) took 70 s. Each prefix is now found once, past the last start.
The search now stops after `clip::WORK` characters (16 codes at their
longest, a few tens of milliseconds) and names why the best candidate so
far failed, as before; a code with words and a few decoys round it is a
few thousand. `--racer-layout
<path>` reads at most 512 KB of the file, so `/dev/zero` or a huge file is
refused instead of read into memory. New tests: a page of prefixes is
searched in bounded time, the flag's file read, and no dropped, doubled
or swapped character of a bundled course's code reads as another layout.
The sim is untouched. The digest stays `0x4e212342b9780fe7`.

## Across an epoch (2026-12-15)

Before this, a `SIM_EPOCH` bump dropped every ghost and every star line on
the next write. Stars are the lifetime bank the car colours open from
(`Book::earned`), and the roadmap promises a colour is never taken back,
so the retune #40 is waiting for would have re-locked every tester's
yellow car. Both files now keep another epoch's lines.

- **Stars.** `stars.txt` reads another epoch's `s` lines into
  `Book::older` (per track the highest count, with its epoch) and writes
  them back under that epoch. `Book::get` and the fork, results and HUD
  rows are this epoch's only: a generated key may build another road after
  a bump, so its track starts again. `earned` takes, per track, the higher
  of this epoch's best and the older one, so a road raced again is not
  counted twice and the bank never shrinks. A best that reaches the older
  count retires the older line.
- **Ghosts.** `GhostStore::older` keeps another epoch's ghost per key and
  mode (the latest epoch's; of one epoch the fastest), never raced as it
  stands. When `begin_race` starts that key in that mode with no ghost of
  this epoch, `GhostStore::carry` drives the old log on the track as built
  now, with the old loadout, and runs on with its last input to the end.
  Unlike `replay_race`, an input change left after the finish is not an
  error (the car may finish sooner now); the race's own log is what is
  kept, so `GhostRun::new` replays it exactly. A finish is this epoch's
  ghost at the tick it reaches now, and a timed one offers its stars
  (`stars::rate` of its `min_margin`). Anything else (time up, the cap)
  drops the line. Either way `ghosts.txt` is written, so a key is carried
  at most once. DEMO never carries. One extra replay of a minute of road
  at race start, beside the one `GhostRun::new` already makes.
- A custom layout is the same road in every epoch, so its ghosts carry
  whenever the car still finishes. A generated key whose road changed
  almost never does, and is dropped the first time it is raced.
- Not carried, as before: run files, the resume checkpoint, the daily
  record and the track cache.

The sim is untouched (`ghost.rs` is store and replay code; no hashed state
moved). The digest stays `0x4e212342b9780fe7`.

## Long-session soak (2026-12-17)

A soak played the core (`app::Game`, the node's real builder and track
store, every save written to disk) for about 200 game hours with the
human-like bot driving through the pad stick, and the Godot build headless
for 35 minutes with a scripted player (menus, pause, focus loss, daily,
editor). The Godot process was flat (RSS, threads, FDs, object and node
counts, no orphans; menus idle under 1% CPU). The core was not:

- `TrackCache` kept every track the session built, about 30 KB each, so a
  long session grew by roughly 2.6 MB per game hour of play.
  `Game::start_seed` now keeps only the new seed's tracks, today's daily and
  the editor's FROM SEED road (`forget_tracks`); a dropped track asked for
  again comes back from the track store.
- `ghosts.txt` gained a line (about 2.5 KB) for every track ever finished,
  was rewritten whole at each finish and read whole at launch. The store now
  keeps at most `ghost::CAPACITY` (200) ghosts of every epoch and mode, least
  recently kept or raced first in the file; a race against a ghost moves it
  to the newest end. A file from before the cap reads in its key order and
  is cut to the last 200 lines.

Left as they are: `stars.txt` (about 30 bytes per finished track, the
lifetime bank the car colours open from, so it cannot drop lines without a
banked total) and the run files (one per run, playtest data pulled with
`just pull-runs`).
