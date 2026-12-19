//! Godot 4 presentation layer for racer: the pseudo-3D renderer, the
//! portrait layout, touch, keys and pad, and the game's screens. No game
//! rules: everything that decides anything is in `racer-sim`, which has no
//! idea this crate exists (DESIGN §6).
//!
//! Built the way Salt Line is built. Follow one frame: [`game`]'s `process`
//! gathers input into [`input::Intents`], hands it to [`app::Game`], applies
//! the [`app::Effect`]s that come back, and if [`frame::Redraw`] says the
//! frame changed, [`screens`] (with [`render`]) paints the game into one
//! [`raster::Canvas`], which is uploaded as one texture.
//!
//! ```text
//! entry      lib            the GDExtension entry point; installs the crash hook
//!            engine_classes the engine classes the game needs, checked at startup
//! adapter    game           the one Godot node (Racer): engine events in, effects out
//! core       app            modes, the run, pause, DEMO (engine-free)
//!            crash          panic report (engine-free); the hook is installed in lib
//!            shake, report  shake-to-report detection and the offline bug report
//!            audio          which sounds play, from the sim's state
//!            daily          the daily run: its day, seed, tracks and record
//!            input, touch   bindings and quantisation; on-screen buttons
//!            builder        tracks built on two worker threads
//!            track_store    built tracks kept on disk (user://tracks)
//! drawing    project        the pseudo-3D road projection, pinned in metres
//!            render         a race painted: road, sprites, car, HUD, pad
//!            screens        title, fork cards, results, pause; their buttons
//!            stars          star targets from a finish's margin; not the sim
//!            raster, font,  the canvas, the bitmap fonts, the 16 colours,
//!            palette,       procedural placeholder sprites at fixed sizes
//!            sprites
//! pacing     frame, layout  redraw flag, menu frame cap; the portrait layout
//! dev        profiling      opt-in (`--features profiling`) frame timing
//! ```
//!
//! Everything but `game` (and `lib`) is engine-free and runs under
//! `cargo test`.

use godot::prelude::*;

pub mod app;
pub mod audio;
pub mod builder;
pub mod cli;
pub mod crash;
pub mod custom;
pub mod daily;
pub mod editor;
pub mod engine_classes;
pub mod font;
pub mod frame;
pub mod game;
pub mod haptics;
pub mod input;
pub mod layout;
pub mod palette;
pub mod perf;
pub mod persist;
#[cfg(feature = "profiling")]
pub mod profiling;
pub mod progress;
pub mod project;
pub mod raster;
pub mod render;
pub mod report;
pub mod scenery;
pub mod screens;
pub mod season;
pub mod shake;
pub mod sprites;
pub mod stars;
pub mod tier;
pub mod touch;
pub mod track_store;

struct RacerExtension;

// SAFETY: gdext cannot check code outside Rust, so `ExtensionLibrary` makes
// the implementor answerable for it (godot-core `init`, "Safety"). Here that
// is this project's GDScript and addons, which only call the exported classes'
// public methods. The safeguard level is gdext's default, not `disengaged`,
// and no other loaded extension defines these class names.
#[gdextension]
unsafe impl ExtensionLibrary for RacerExtension {
    fn on_stage_init(stage: InitStage) {
        // Scene is the first stage the node's classes, and `ProjectSettings`
        // for finding `user://`, can be relied on. gdext installed its own
        // panic hook before this runs; `crash::install` chains it.
        //
        // Not in the editor: a panic there is the developer's to read in the
        // output panel, and the editor hot-reloads this library
        // (`reloadable = true`), which is where a hook left pointing into an
        // unloaded library would bite. Android runs on a stripped engine
        // (docs/godot-templates.md); a class it lacks fails here, by name,
        // rather than mid-race.
        if stage == InitStage::Scene && !godot::classes::Engine::singleton().is_editor_hint() {
            crash::install(Some(game::user_file(crash::REPORT_PATH)));
            engine_classes::check();
        }
    }

    fn on_stage_deinit(stage: InitStage) {
        // The hook is code in this library; take it out before the library
        // goes. Does nothing if it was never installed.
        if stage == InitStage::Scene {
            crash::uninstall();
        }
    }
}
