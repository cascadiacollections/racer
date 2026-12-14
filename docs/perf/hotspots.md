# Where frame time goes

Desktop measurement, not a phone. Host x86_64, headless, Godot 4.7.2
Compatibility renderer. The binary is the stripped Linux template from
[templates.md](templates.md) (`v4.7.2.stable.custom_build`, safeguards
balanced) with the release `libracer_godot.so`. Command:

```text
./racer --headless -- --racer-bench --racer-bench-seconds 8
```

`--racer-bench` is the stress run: demo bot, seed `20261004`, fixed fork
picks. That seed's generated tracks are the busiest scene the game builds
(traffic, roadside sprites, the HUD raster). The Godot scene stays a
`Node2D`, the `Racer` node, and the engine's own nodes. There is no second
scene packed with nodes.

The log line, after a 2 s warm-up (`n=871` of 1162 frames):

```text
frame_ms mean=6.90 p95=6.99 p99=7.04 max=7.11
```

Means over those same 871 frames, from the CSV
(`physics_ms`, `sim_tick_ms`, `node_count`, `boundary_calls` are the columns
added in this phase):

| Measure | Mean | What it is |
| --- | ---: | --- |
| Frame interval | 6.90 ms | Wall clock from one frame to the next |
| Outside `process` | 6.84 ms | Frame interval minus `process_ms` |
| `process` | 0.061 ms | Input, `Game::tick`, raster, upload |
| of which `Game::tick` | 0.0036 ms | Rust sim and game mode. About two 120 Hz steps |
| Godot physics frame | 0.006 ms | `TIME_PHYSICS_PROCESS`. The game does not use Godot physics |
| Draw calls | 0 | `RENDER_TOTAL_DRAW_CALLS_IN_FRAME` on this headless run |
| Nodes | 20 | `OBJECT_NODE_COUNT`, constant |
| Boundary calls | 29 | Engine API calls from the frame path, including the five monitor reads |

## Ranking

1. **Frame pacing, not the sim.** About 99% of the 6.90 ms is outside
   `process`. This headless run is waiting on the frame interval. It is not
   a GPU-bound phone trace, and it is not a reason to rewrite the raster.
2. **The rest of `process`.** Raster, texture upload, input and audio sit in
   the 0.061 ms and are about 0.058 ms once `Game::tick` is subtracted.
   Phase 1's size build already showed the largest functions are that
   raster (`editor::draw::frame`, `screens::frame`, `render::road`). They are
   not the frame interval.
3. **`Game::tick`.** 0.0036 ms a frame on this run. The release harness in
   [opt-level.md](opt-level.md) timed a fixed fixture at 169 ns a call; a
   generated track with the demo bot is slower than that fixture and still
   far under the frame. [benches.md](benches.md) times that step on both
   roads.
4. **Godot physics.** 0.006 ms. There is no physics body in the project.
   The monitor is the engine's physics tick, which this profile still runs
   because `disable_physics_*` is a template flag and this desktop binary is
   the one built with that profile. It is not the race's collisions.
5. **Draw-call and node counts do not describe the picture.** The monitor
   reported 0 draw calls on every warmed-up frame, while the game uploads one
   texture and draws it. Node count stayed 20. The pixels are the software
   raster, not a tree of Godot sprites.

Static and video memory monitors read 0 on this headless run. Thermal and
headroom are blank, as they are off a phone.

A release build does not draw the overlay. The numbers above come from the
CSV `--racer-bench` writes. The overlay, in a debug build, shows the same
fields: process, physics, sim tick, draw calls, node count, boundary calls.
