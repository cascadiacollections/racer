# Fuzz targets

Coverage-guided fuzzing ([cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz),
libFuzzer) of everything the game reads from outside itself: a share code
someone pasted, a run file, the ghost store, the saves in the user data
directory. Each of those formats promises to be *total* (any text is a value
or an error, never a panic), and several promise a round trip. A target
states one such rule for every input; the fuzzer looks for the input that
breaks it.

One target is not a reader: `app` plays the whole game. Its input is a
script of taps, keys, pad buttons and whatever else a player and a platform
can do, and the rule is that the game never panics and never writes a save
its own reader turns down.

This sits beside the property tests (`crates/racer-sim/tests/properties.rs`,
`layout/tests.rs`), it does not replace them. Proptest draws inputs from a
generator and runs in every `cargo test`. libFuzzer mutates inputs toward
branches it has not reached yet, so given minutes rather than milliseconds it
gets past the checks a generator rarely satisfies by luck: a count one past
its limit, a timer of zero, a file cut between two tokens.

## Running

```bash
cargo install cargo-fuzz --locked   # once
just fuzz                           # every target, 60 s each
just fuzz 600                       # ten minutes each
just fuzz 300 race saves            # two targets, five minutes each
```

`tools/fuzz.sh` is what the recipe and CI both run. It makes the seeds,
builds the targets and runs each in turn; a finding stops it with exit
status 1, the failing input under `fuzz/artifacts/<target>/` and the command
that replays it.

It runs on the pinned toolchain. cargo-fuzz asks for nightly only for its
sanitizers, and the targets are built without one (`--sanitizer none`, with
debug assertions and overflow checks on): `racer-sim` forbids `unsafe` and
the `racer-godot` readers are safe code, so there is no memory error for
AddressSanitizer to find that a panic does not already report.

## Targets

| Target | Input | The rule |
|---|---|---|
| `layout_bytes` | bytes | Any bytes are a layout or an error. A layout that decodes is sound, builds a track, has one code that reads back as itself, and bytes that are refused are refused as a code too. |
| `layout_code` | text | The same for a code as text, and for a layout file (`LayoutFile`). |
| `codec` | bytes | The bit reader and the Rice, gamma, exp-Golomb and wide codes never panic or loop on any bytes in any order of reads, and read back what they wrote; base32 and the checksum frame round-trip, and a flipped bit is caught. |
| `race` | a track, a loadout, held inputs | On every tick the car is finite, under its top speed and inside the barriers; the race ends; its own log replays to the same state, as a replay and as a ghost. |
| `run_file` | text | Any text is a run file or an error; one that parses is written back the same, and replays (or is refused) the same way every time. |
| `ghost_store` | text | "A damaged file loses the damaged ghosts, never the game": reading never panics, `classify` and `decode` agree, and readying any kept ghost is `Some` or `None` in bounded time. |
| `saves` | text | `racer-godot`'s readers: the mid-race checkpoint, the daily record, the kept layouts and draft, a stored track, a layout from the command line. Each writes back what it read, and what it accepts can be resumed or raced. |
| `app` | a script | The game core (`racer_godot::app::Game`) under a monkey: taps on the buttons each frame drew, keys, pad, stray fingers, back, long and short frames, the window resized or minimised, focus lost, the clipboard, a full disk, midnight, the process killed and launched again from its saves. Every frame with an event is drawn, and the last of a run of idle ones. Nothing panics; every save is one its reader takes; DEMO saves nothing. |

`saves` and `app` need `racer-godot` (the `godot` feature); the others build
with nothing but the sim. `app` gets its tracks from a builder that hands out
the stock tracks by key and refuses one key in sixteen, so it plays races,
forks and refusals without generating anything; a proof the editor asks for
is the real `Layout::prove`.

Two things in `src/lib.rs` keep the targets fast and deep:

- **`spliced`**: a code ends in a CRC-16 no fuzzer guesses, so a target that
  took a file with a code in it as plain text would never get a mutated
  layout past the checksum. Text targets take the layout's bytes and the
  text apart, and the harness frames the bytes into the text.
- **`Stock`**: a `Tracks` that hands out fixtures and bundled courses for any
  key, so a five-track run's state machine is driven by any log without
  generating and proving a track (tens of milliseconds each).

`examples/seeds.rs` writes each target's starting inputs from the encoders
themselves (bundled courses, bot-driven races and runs, real save files), so
they follow the formats and are not committed.

## A finding

1. Replay it: `cargo fuzz run --sanitizer none --debug-assertions --features godot <target> fuzz/artifacts/<target>/<file>`
   (`cargo fuzz tmin …` with the same arguments shrinks it; `cargo fuzz fmt`
   prints it).
2. Decide which is wrong, the code or the rule. A target that asserts
   something the format never promised is a bug in the target.
3. Fix it, and pin the input as an ordinary named test beside the code it
   broke, the way a proptest counterexample is kept. The corpus and the
   artifacts are not committed, so the test is what keeps the case covered.

A change to a format should come with its target: a new field read from a
file is a new way to be handed nonsense.

## CI

`.github/workflows/fuzz.yml` runs every target for a short time on a pull
request that touches the sim, the readers or the targets, and for longer on
a weekly schedule, where the corpus is carried from one run to the next.
