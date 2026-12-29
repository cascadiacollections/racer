//! The one Godot node: the adapter between the engine and the engine-free
//! game (`app`), as in Salt Line.
//!
//! ```text
//!   input():  key/pad down ──► Event      on_notification():
//!             finger       ──► Event        focus out / paused ──► Game::focus_lost
//!   back gesture           ──► Event::Back
//!   process(delta)
//!     ├─ crash::panicked()? ──yes──► Game::broken_tick, file effects dropped,
//!     │                               error screen
//!     ├─ gather   queued events + keys/pads held + stick ──► Intents
//!     ├─ crash::note (for the report) then Game::tick(delta, Intents)
//!     │                               ──► effects applied in order
//!     │    (sounds: one AudioStreamPlayer per one-shot, the engine and
//!     │    tyre loops, the title music; all from art/audio, see audio.rs)
//!     ├─ frame cap: menus idle at frame::IDLE_FPS
//!     └─ Redraw::due(busy)? ──► screens::frame ──► Canvas ──► one ImageTexture
//!   draw(): the texture at the origin, 1:1; the viewport's canvas_items/keep
//!           stretch scales the 180-wide buffer to the window and letterboxes
//! ```
//!
//! Presses are events (a key tapped inside one frame still counts once);
//! holds are polled. Every binding is in `input.rs`, not project.godot.

use godot::classes::image::Format;
use godot::classes::notify::CanvasItemNotification;
use godot::classes::{
    AudioStream, AudioStreamPlayer, DisplayServer, Engine, INode2D, Image, ImageTexture, Input,
    InputEvent, InputEventJoypadButton, InputEventKey, InputEventScreenDrag, InputEventScreenTouch,
    Node2D, Os, ProjectSettings, RenderingServer, ResourceLoader, Shader, ShaderMaterial, Time,
};
use godot::global::{JoyAxis, JoyButton, Key};
use godot::obj::EngineEnum;
use godot::prelude::*;

use crate::app::{Effect, Game, Mode};
use crate::audio::{Loops, Sfx, Tune, AMBIENT_FILE, DRIFT_FILE, ENGINE_FILE};
use crate::builder::{generate, worker_count, Worker};
use crate::crash;
use crate::daily::DailyRecord;
use crate::frame::{frame_cap, tighter_cap, Redraw};
use crate::haptics::Haptic;
use crate::input::{self, Event, Intents};
use crate::perf;
use crate::raster::Canvas;
use crate::screens;
use crate::sprites::Art;
use crate::track_store::TrackStore;

const KEYS: [(input::Key, Key); 13] = [
    (input::Key::Left, Key::LEFT),
    (input::Key::Right, Key::RIGHT),
    (input::Key::Up, Key::UP),
    (input::Key::Down, Key::DOWN),
    (input::Key::A, Key::A),
    (input::Key::D, Key::D),
    (input::Key::W, Key::W),
    (input::Key::S, Key::S),
    (input::Key::Space, Key::SPACE),
    (input::Key::Shift, Key::SHIFT),
    (input::Key::Enter, Key::ENTER),
    (input::Key::Escape, Key::ESCAPE),
    (input::Key::P, Key::P),
];

const PADS: [(input::Pad, JoyButton); 12] = [
    (input::Pad::Left, JoyButton::DPAD_LEFT),
    (input::Pad::Right, JoyButton::DPAD_RIGHT),
    (input::Pad::Up, JoyButton::DPAD_UP),
    (input::Pad::Down, JoyButton::DPAD_DOWN),
    (input::Pad::South, JoyButton::A),
    (input::Pad::East, JoyButton::B),
    (input::Pad::West, JoyButton::X),
    (input::Pad::North, JoyButton::Y),
    (input::Pad::L1, JoyButton::LEFT_SHOULDER),
    (input::Pad::R1, JoyButton::RIGHT_SHOULDER),
    (input::Pad::Start, JoyButton::START),
    (input::Pad::Back, JoyButton::BACK),
];

/// A trigger past this reads as pressed.
const TRIGGER_PULL: f32 = 0.5;
/// The vibration setting: `on` or `off`, in the user data directory.
const HAPTICS_FILE: &str = "haptics.txt";
/// Music, the engine and the stings. `off` is mute; missing is on.
const SOUND_FILE: &str = "sound.txt";
const CALM_FILE: &str = "calm.txt";
const LIVERY_FILE: &str = "livery.txt";
/// Shake-to-report: `on` or `off`. Missing uses the build default.
const SHAKE_REPORT_FILE: &str = "shake_report.txt";

/// The title music sits under the effects.
const MUSIC_DB: f32 = -7.0;

/// The players: one per one-shot (in `Sfx::ALL` order), the three loops
/// and one per title tune (in `Tune::ALL` order). `None` where the file
/// failed to load: that sound is silent.
#[derive(Default)]
struct Players {
    sfx: Vec<Option<Gd<AudioStreamPlayer>>>,
    engine: Option<Gd<AudioStreamPlayer>>,
    drift: Option<Gd<AudioStreamPlayer>>,
    ambient: Option<Gd<AudioStreamPlayer>>,
    music: Vec<Option<Gd<AudioStreamPlayer>>>,
}

/// A linear volume in thousandths, in decibels.
fn thousandths_db(v: u16) -> f32 {
    if v == 0 {
        -80.0
    } else {
        (20.0 * (f32::from(v) / 1000.0).log10()).max(-80.0)
    }
}

/// Start, retune or stop a loop: silent is stopped.
/// How many engine calls this made. A silent player is zero.
fn set_loop(player: &mut Option<Gd<AudioStreamPlayer>>, volume: u16, pitch: Option<u16>) -> u32 {
    let Some(p) = player else { return 0 };
    let mut n = 0;
    if volume == 0 {
        n += 1;
        if p.is_playing() {
            p.stop();
            n += 1;
        }
        return n;
    }
    p.set_volume_db(thousandths_db(volume));
    n += 1;
    if let Some(pitch) = pitch {
        p.set_pitch_scale((f32::from(pitch) / 1000.0).max(0.05));
        n += 1;
    }
    n += 1;
    if !p.is_playing() {
        p.play();
        n += 1;
    }
    n
}

/// The game node.
#[derive(GodotClass)]
#[class(base = Node2D)]
pub struct Racer {
    base: Base<Node2D>,
    g: Game,
    art: Art,
    /// The livery `art.car` was drawn in. Redrawn only when it changes.
    car_paint: crate::sprites::Livery,
    canvas: Canvas,
    events: Vec<Event>,
    intents: Intents,
    redraw: Redraw,
    image: Option<Gd<Image>>,
    texture: Option<Gd<ImageTexture>>,
    /// The frame's indices for the image, in two buffers filled in turn so
    /// that an update neither allocates nor writes into the one the image
    /// still holds.
    bufs: [PackedByteArray; 2],
    /// The buffer the image is not holding, filled by the next update.
    flip: usize,
    /// Looks the texture's palette indices up as colours (`PALETTE_SHADER`).
    material: Option<Gd<ShaderMaterial>>,
    /// The palette last handed to `material`, so it is set only on change.
    shown_palette: Option<crate::palette::Palette>,
    project_cap: i32,
    /// The window size last seen, so a resize still rechecks direct-to-screen.
    inset_for: (i32, i32),
    /// Bottom inset from the safe rect, refreshed when that rect changes,
    /// on resume, and while no non-empty rect has been seen.
    inset_cache: crate::layout::InsetCache,
    /// Focus returned or the app resumed: read the safe rect again.
    inset_force: bool,
    inset: i32,
    /// The platform's cap from its power state (0 is none), set by
    /// `godot/platform_services.gd` from the `DevicePower` autoload.
    platform_cap: i32,
    /// Where finished runs are kept for playtest analysis: the app's
    /// external files directory on Android (adb can read it), `user://runs`
    /// elsewhere. Set by `godot/platform_services.gd`.
    runs_dir: String,
    /// A damaged file could not be moved aside, so nothing may be written
    /// over the save paths until the next launch.
    hold_saves: bool,
    cap: i32,
    /// Whether the engine is in low-processor mode: on with the menu cap,
    /// so a frame `redraw` skips is not presented either. On Android the
    /// engine then skips the buffer swap, and with it the GPU driver's
    /// fixed cost per frame shown, most of what a still menu spends. The
    /// cap still paces anything that moves (the engine waits for the longer
    /// of the two); racing leaves it off and keeps the project's pacing.
    low_processor: bool,
    /// The root viewport renders direct to the screen, which Godot draws
    /// upside down, so the texture is drawn mirrored (`direct_to_screen`).
    flip_y: bool,
    audio: Players,
    #[cfg(feature = "profiling")]
    profile: crate::profiling::Profile,
    /// `--racer-gpu-check`: the comparison of the screen with the frame
    /// drawn, and which of its scenes is running (`start_check_scene`).
    #[cfg(feature = "profiling")]
    gpu_check: Option<(crate::profiling::GpuCheck, u32)>,
    /// When this frame's `process` began, to time the frame (`perf`).
    frame_started: Option<std::time::Instant>,
    device_reads: perf::DeviceReads,
    /// The pad whose button was the last thing pressed, if a key or a
    /// finger has not been since: the pad to rumble.
    pad: Option<i32>,
    /// A phone or tablet: a device that can vibrate itself.
    handheld: bool,
    /// The debug frame-time overlay (`perf::Hud`); absent from release
    /// builds, and until `ready`.
    #[cfg(debug_assertions)]
    hud: Option<perf::Hud>,
    /// Show the overlay: on a phone, or with `--racer-perf` or
    /// `--racer-bench`.
    #[cfg(debug_assertions)]
    hud_shown: bool,
    /// `--racer-bench`: the soak benchmark, while it runs.
    bench: Option<perf::Bench>,
    /// Engine API calls so far this frame. Reset at the start of `process`.
    boundary: u32,
}

#[godot_api]
impl INode2D for Racer {
    fn init(base: Base<Node2D>) -> Self {
        Racer {
            base,
            g: Game::new(Box::new(Worker::with(
                worker_count(),
                TrackStore::new(tracks_dir()).source(generate()),
            ))),
            art: Art::new(),
            car_paint: crate::sprites::Livery::Red,
            canvas: Canvas::new(crate::layout::W, crate::layout::H_MIN),
            events: Vec::new(),
            intents: Intents::default(),
            redraw: Redraw::default(),
            image: None,
            texture: None,
            bufs: [PackedByteArray::new(), PackedByteArray::new()],
            flip: 0,
            material: None,
            shown_palette: None,
            project_cap: 0,
            inset_for: (0, 0),
            inset_cache: crate::layout::InsetCache::default(),
            inset_force: false,
            inset: 0,
            platform_cap: 0,
            runs_dir: String::new(),
            cap: -1,
            low_processor: false,
            flip_y: false,
            audio: Players::default(),
            #[cfg(feature = "profiling")]
            profile: crate::profiling::Profile::default(),
            #[cfg(feature = "profiling")]
            gpu_check: None,
            frame_started: None,
            device_reads: perf::DeviceReads::default(),
            pad: None,
            handheld: false,
            #[cfg(debug_assertions)]
            hud: None,
            #[cfg(debug_assertions)]
            hud_shown: false,
            bench: None,
            hold_saves: false,
            boundary: 0,
        }
    }

    fn ready(&mut self) {
        // Before anything else that might panic: the report the last
        // session left, for the title to offer.
        find_last_crash(&mut self.g);
        self.project_cap = Engine::singleton().get_max_fps();
        self.palette_material();
        self.direct_to_screen();
        self.load_saved_ghosts();
        self.load_saved_stars();
        self.load_saved_livery();
        self.load_saved_daily();
        if crate::persist::keep_aside_damaged_runs(&self.runs_directory()) > 0 {
            self.g.note_damaged_save();
        }
        let slots = self.take_save(&layouts_path(crate::editor::store::SLOTS_FILE));
        let draft = self.take_save(&layouts_path(crate::editor::store::DRAFT_FILE));
        self.g.load_layouts(
            slots.as_ref().map(|(_, text)| text.as_str()),
            draft.as_ref().map(|(_, text)| text.as_str()),
        );
        self.g.modern_touch = self
            .take_save(&user_path("controls.txt"))
            .is_none_or(|(_, text)| text.trim() != "buttons");
        self.g.touch_pad = self
            .take_save(&user_path(TOUCH_PAD_FILE))
            .is_some_and(|(_, text)| text.trim() == "on");
        self.handheld = Os::singleton().has_feature("mobile");
        let haptics_path = user_path(HAPTICS_FILE);
        let (on, bad) = read_haptics(&haptics_path);
        // A file that is not text used to look missing, so the next toggle
        // wrote over it. Keep it aside; a temporary sibling can still be
        // the setting the rename never finished.
        self.g.haptics = if let Some(bad) = bad {
            if self.keep_aside(&bad) {
                read_haptics(&haptics_path).0
            } else {
                on
            }
        } else {
            on
        };
        let sound_path = user_path(SOUND_FILE);
        let (on, bad) = read_haptics(&sound_path);
        self.g.sound_on = if let Some(bad) = bad {
            if self.keep_aside(&bad) {
                read_haptics(&sound_path).0
            } else {
                on
            }
        } else {
            on
        };
        let calm_path = user_path(CALM_FILE);
        let (on, bad) = read_calm(&calm_path);
        self.g.calm = if let Some(bad) = bad {
            if self.keep_aside(&bad) {
                read_calm(&calm_path).0
            } else {
                on
            }
        } else {
            on
        };
        let os = Os::singleton();
        self.g.set_host(crate::report::Host {
            os_name: os.get_name().to_string(),
            os_version: os.get_version().to_string(),
            device: os.get_model_name().to_string(),
        });
        let shake_default =
            crate::shake::default_enabled(os.is_debug_build(), perf::device::testflight());
        let shake_path = user_path(SHAKE_REPORT_FILE);
        let (on, bad) = read_shake_report(&shake_path, shake_default);
        self.g.shake_to_report = if let Some(bad) = bad {
            if self.keep_aside(&bad) {
                read_shake_report(&shake_path, shake_default).0
            } else {
                on
            }
        } else {
            on
        };
        self.setup_audio();
        self.configure_launch();
        godot_print!(
            "racer: sim epoch {} ({:#018x})",
            racer_sim::SIM_EPOCH,
            racer_sim::EPOCH_DIGEST
        );
    }

    fn process(&mut self, delta: f64) {
        self.boundary = 0;
        #[cfg(feature = "profiling")]
        self.check_screen();
        let started = std::time::Instant::now();
        let frame_ms = self
            .frame_started
            .replace(started)
            .map(|then| (started - then).as_secs_f64() * 1000.0);
        let sim_tick_ms = if crash::panicked() {
            // gdext caught a panic. Stop on the error screen: no sim step,
            // and `apply` drops every file effect of the half-updated state.
            self.gather();
            let fx = self.g.broken_tick(delta, &self.intents, crash::report);
            self.apply(fx);
            0.0
        } else {
            if self.bench.is_some() && matches!(self.g.mode, Mode::Title | Mode::Results) {
                // The benchmark drives the same seed again whenever a run ends.
                self.g.start_seed(perf::BENCH_SEED, true);
            }
            self.gather();
            // Before this frame's input is acted on, so a panic inside
            // `tick` still reports the run as it was.
            self.g.note_crash();
            let sim_at = std::time::Instant::now();
            let fx = self.g.tick(delta, &self.intents);
            let sim_tick_ms = sim_at.elapsed().as_secs_f64() * 1000.0;
            self.apply(fx);
            sim_tick_ms
        };
        let on_menu = self.g.on_menu();
        let cap = frame_cap(on_menu, tighter_cap(self.project_cap, self.platform_cap));
        if cap != self.cap {
            self.cross(1);
            Engine::singleton().set_max_fps(cap);
            self.cap = cap;
        }
        if on_menu != self.low_processor {
            self.low_processor = on_menu;
            Os::singleton().set_low_processor_usage_mode(on_menu);
        }
        let rendered = self.redraw.due(self.g.busy());
        if rendered {
            #[cfg(feature = "profiling")]
            let raster = std::time::Instant::now();
            if self.car_paint != self.g.livery() {
                self.art.car = crate::sprites::CarArt::paint(self.g.livery());
                self.car_paint = self.g.livery();
            }
            let buttons = screens::frame(&mut self.g, &mut self.canvas, &self.art);
            self.g.set_buttons(buttons);
            #[cfg(feature = "profiling")]
            self.profile.raster(raster.elapsed());
            #[cfg(feature = "profiling")]
            let upload = std::time::Instant::now();
            self.upload();
            #[cfg(feature = "profiling")]
            self.profile.upload(upload.elapsed());
            #[cfg(feature = "profiling")]
            if let Some((check, _)) = self.gpu_check.as_mut() {
                // Only racing frames: a scene's count is of the road.
                if self.g.mode == Mode::Racing && !self.g.paused {
                    let c = &self.canvas;
                    check.expect(c.indices(), c.palette(), c.w, c.h);
                }
            }
        }
        #[cfg(feature = "profiling")]
        for line in self.profile.frame(delta, started.elapsed(), &self.g) {
            godot_print!("{line}");
        }
        if let Some(frame_ms) = frame_ms {
            self.measure(frame_ms, started.elapsed(), sim_tick_ms, rendered, delta);
        }
    }

    fn exit_tree(&mut self) {
        // A native window close need not send focus-out before teardown.
        self.suspend_play();
        self.end_bench("closed");
        // Stop every voice while the audio driver is still running. Godot
        // schedules a fade-out on the mixer thread rather than releasing
        // playback synchronously (godotengine/godot#95484).
        for player in self
            .audio
            .sfx
            .iter_mut()
            .chain(self.audio.music.iter_mut())
            .chain([
                &mut self.audio.engine,
                &mut self.audio.drift,
                &mut self.audio.ambient,
            ])
            .flatten()
        {
            player.stop();
            player.set_stream(Gd::<AudioStream>::null_arg());
        }
        // Give the mixer a short grace period to consume the stops before
        // SceneTree teardown shuts the driver down. stop() alone still
        // leaked the active title WAV on Godot 4.7.2 / Windows ARM64.
        Os::singleton().delay_msec(100);
    }

    fn draw(&mut self) {
        let Some(t) = self.texture.clone() else {
            return;
        };
        if self.flip_y {
            // Mirror the drawing (not the node, so input is unchanged): row
            // y lands on row h - y.
            self.cross(1);
            let h = t.get_height() as f32;
            self.cross(1);
            self.base_mut()
                .draw_set_transform_ex(Vector2::new(0.0, h))
                .scale(Vector2::new(1.0, -1.0))
                .done();
        }
        self.cross(1);
        self.base_mut().draw_texture(&t, Vector2::ZERO);
    }

    fn input(&mut self, event: Gd<InputEvent>) {
        let event = match event.try_cast::<InputEventKey>() {
            Ok(key) => {
                if key.is_pressed() && !key.is_echo() {
                    self.pad = None;
                    let code = key.get_keycode();
                    if let Some((k, _)) = KEYS.iter().find(|(_, g)| *g == code) {
                        self.events.push(Event::Key(*k));
                    }
                    // Letters and digits are also typed: names, seeds and
                    // the editor's shortcuts.
                    if let Some(c) = typed(code) {
                        self.events.push(Event::Key(input::Key::Char(c)));
                    } else if code == Key::BACKSPACE {
                        self.events.push(Event::Key(input::Key::Backspace));
                    }
                }
                return;
            }
            Err(e) => e,
        };
        let event = match event.try_cast::<InputEventJoypadButton>() {
            Ok(b) => {
                if b.is_pressed() {
                    self.pad = Some(b.get_device());
                    let idx = b.get_button_index();
                    if let Some((p, _)) = PADS.iter().find(|(_, g)| *g == idx) {
                        self.events.push(Event::Pad(*p));
                    }
                }
                return;
            }
            Err(e) => e,
        };
        let event = match event.try_cast::<InputEventScreenDrag>() {
            Ok(drag) => {
                let pos = self.local(drag.clone().upcast(), drag.get_position());
                self.events.push(Event::FingerMoved {
                    index: drag.get_index(),
                    x: pos.x,
                    y: pos.y,
                });
                return;
            }
            Err(e) => e,
        };
        if let Ok(touch) = event.try_cast::<InputEventScreenTouch>() {
            let index = touch.get_index();
            if touch.is_pressed() && !touch.is_canceled() {
                self.pad = None;
                let pos = self.local(touch.clone().upcast(), touch.get_position());
                self.events.push(Event::FingerDown {
                    index,
                    x: pos.x,
                    y: pos.y,
                });
            } else {
                self.events.push(Event::FingerUp { index });
            }
        }
    }

    fn on_notification(&mut self, what: CanvasItemNotification) {
        match what {
            CanvasItemNotification::WM_GO_BACK_REQUEST => {
                self.events.push(Event::Back);
            }
            CanvasItemNotification::WM_WINDOW_FOCUS_OUT
            | CanvasItemNotification::APPLICATION_FOCUS_OUT
            | CanvasItemNotification::APPLICATION_PAUSED => {
                if what == CanvasItemNotification::APPLICATION_PAUSED {
                    self.end_bench("paused");
                }
                self.suspend_play();
            }
            CanvasItemNotification::WM_WINDOW_FOCUS_IN
            | CanvasItemNotification::APPLICATION_FOCUS_IN
            | CanvasItemNotification::APPLICATION_RESUMED => {
                // The safe rect can change while we were away, with the
                // window the same size.
                self.inset_force = true;
                self.redraw.mark();
            }
            _ => {}
        }
    }
}

/// The character a key types, for [`input::Key::Char`]: `A`-`Z`, `0`-`9`.
fn typed(code: Key) -> Option<u8> {
    let o = code.ord();
    if (Key::A.ord()..=Key::Z.ord()).contains(&o) {
        Some(b'A' + (o - Key::A.ord()) as u8)
    } else if (Key::KEY_0.ord()..=Key::KEY_9.ord()).contains(&o) {
        Some(b'0' + (o - Key::KEY_0.ord()) as u8)
    } else if (Key::KP_0.ord()..=Key::KP_9.ord()).contains(&o) {
        Some(b'0' + (o - Key::KP_0.ord()) as u8)
    } else {
        None
    }
}

/// `user://tracks` as a filesystem path: the built tracks kept between
/// launches (`track_store`), app-private, read and written by the builder
/// threads (which never call the engine: the path is resolved here).
fn tracks_dir() -> std::path::PathBuf {
    ProjectSettings::singleton()
        .globalize_path("user://tracks")
        .to_string()
        .into()
}

/// `user://layouts/<name>` as a filesystem path: the slots file and the
/// draft (DESIGN §9.11), app-private like the ghosts.
fn layouts_path(name: &str) -> std::path::PathBuf {
    let dir = ProjectSettings::singleton()
        .globalize_path("user://layouts")
        .to_string();
    std::path::Path::new(&dir).join(name)
}

/// Write (or with `None`, delete) a layouts file: to a temporary file, then
/// renamed over the old one, so a crash mid-write leaves the last good
/// file. Returns whether it worked; a failure is logged. A file that is
/// not text is left where it is.
fn store_layouts_file(name: &str, text: Option<&str>) -> bool {
    let path = layouts_path(name);
    if matches!(
        crate::persist::opened_save(&path),
        crate::persist::Opened::Unreadable { .. }
    ) {
        godot_warn!("racer: not replacing unreadable {}", path.display());
        return false;
    }
    let done = match text {
        Some(text) => write_atomic(&path, text),
        None => {
            // A stale temporary copy would be read back as the file.
            let _ = std::fs::remove_file(path.with_extension("tmp"));
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        }
    };
    if let Err(e) = &done {
        godot_warn!("racer: could not write {}: {e}", path.display());
    }
    done.is_ok()
}

impl Racer {
    /// One frame's timing, for the overlay and the benchmark (`perf`). The
    /// monitors read here (draw calls, video memory) describe the frame the
    /// renderer last finished, one behind the one just processed.
    /// Count `n` engine API calls on this frame's boundary tally.
    fn cross(&mut self, n: u32) {
        self.boundary = self.boundary.saturating_add(n);
    }

    fn measure(
        &mut self,
        frame_ms: f64,
        process: std::time::Duration,
        sim_tick_ms: f64,
        rendered: bool,
        delta: f64,
    ) {
        #[cfg(not(debug_assertions))]
        if self.bench.is_none() {
            return;
        }
        // Sample::read issues five Performance monitor queries.
        self.cross(5);
        let mut sample = perf::Sample::read(
            frame_ms,
            process.as_secs_f64() * 1000.0,
            sim_tick_ms,
            self.boundary,
            rendered,
        );
        self.device_reads.fill(&mut sample);
        #[cfg(debug_assertions)]
        if let Some(hud) = self.hud.as_mut() {
            hud.update(self.hud_shown, &sample, delta);
        }
        #[cfg(not(debug_assertions))]
        let _ = delta;
        if let Some(bench) = self.bench.as_mut() {
            bench.record(sample);
            if bench.finish_if_due() {
                self.end_bench("done");
                // The file is written; the process can go.
                self.leave();
            }
        }
    }

    fn suspend_play(&mut self) {
        self.events.clear();
        if !crash::panicked() {
            let fx = self.g.focus_lost();
            self.apply(fx);
        }
    }

    /// Leave the app. iOS ignores `SceneTree::quit` and aborts in `exit`,
    /// so it uses the same immediate exit as the benchmark (`process_exit`).
    fn leave(&mut self) {
        self.cross(2);
        if perf::device::process_exit(cfg!(target_os = "ios"))
            == perf::device::ProcessExit::Immediate
        {
            #[cfg(target_os = "ios")]
            {
                self.suspend_play();
                perf::device::exit_now();
            }
        }
        #[cfg(not(target_os = "ios"))]
        self.base().get_tree().quit();
    }

    /// Write the benchmark's frames, if one is running, and stop it. `why`
    /// names the file: `done` for a full run, `paused` or `closed` for one
    /// cut short, which is still worth reading.
    fn end_bench(&mut self, why: &str) {
        let Some(bench) = self.bench.take() else {
            return;
        };
        self.g.fixed_forks = false;
        godot_print!("{}", bench.summary_line());
        let stamp = Time::singleton().get_unix_time_from_system() as u64;
        let path = user_path(&format!("bench/bench-{stamp}-{why}.csv"));
        match write_atomic(&path, &bench.csv()) {
            Ok(()) => {
                godot_print!("racer-bench: wrote {}", path.display());
            }
            Err(e) => {
                godot_warn!("racer-bench: could not write {}: {e}", path.display());
            }
        }
    }
}

/// `user://<name>` as a filesystem path.
/// Whether the one-thumb pad is shown: `on` or `off`, in the user data
/// directory. Missing means off.
const TOUCH_PAD_FILE: &str = "touch-pad.txt";

fn user_path(name: &str) -> std::path::PathBuf {
    let dir = ProjectSettings::singleton()
        .globalize_path("user://")
        .to_string();
    std::path::Path::new(&dir).join(name)
}

/// `user://…` as a filesystem path. `user_url` is a `user://` path such as
/// [`crash::REPORT_PATH`].
pub(crate) fn user_file(user_url: &str) -> std::path::PathBuf {
    let name = user_url.strip_prefix("user://").unwrap_or(user_url);
    user_path(name)
}

/// Maximum crash report size read by [`find_last_crash`], matching
/// `persist::MAX_BYTES` and `progress::MAX_BYTES`.
const MAX_CRASH_BYTES: u64 = 4 * 1024 * 1024;

/// Pick up a report the last session left, for the title to offer.
/// Reads at most [`MAX_CRASH_BYTES`] bytes so an oversized or endless file
/// (such as `/dev/zero`) cannot stall launch or exhaust memory.
fn find_last_crash(g: &mut Game) {
    use std::io::Read as _;
    if crash::report_file().is_none() {
        crash::set_report_file(user_file(crash::REPORT_PATH));
    }
    let Some(path) = crash::report_file() else {
        return;
    };
    let report = std::fs::File::open(path)
        .ok()
        .and_then(|file| {
            let mut bytes = Vec::new();
            file.take(MAX_CRASH_BYTES + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() as u64 > MAX_CRASH_BYTES {
                return None;
            }
            String::from_utf8(bytes).ok()
        })
        .filter(|t| !t.trim().is_empty());
    g.set_last_crash(report);
}

/// The player copied last session's report, or started a run: keep it as
/// the old report, beside the one the hook writes, and stop offering it.
fn retire_crash_file() {
    let Some(from) = crash::report_file() else {
        return;
    };
    let name = crash::OLD_REPORT_PATH
        .strip_prefix("user://")
        .unwrap_or(crash::OLD_REPORT_PATH);
    let to = from.with_file_name(name);
    if let Err(e) = std::fs::rename(from, &to) {
        godot_warn!("racer: could not move {}: {e}", crash::REPORT_PATH);
    }
}

/// Write `text` to a temporary file beside `path`, then rename it over
/// `path`, so a crash mid-write leaves the last good file.
fn write_atomic(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    crate::persist::write_atomic(path, text)
}

/// Whether a preference file may be replaced. A damaged save that could
/// not be moved aside blocks every preference write, and a file that is
/// not text is never the one a new setting replaces.
fn may_replace_pref(hold_saves: bool, path: &std::path::Path) -> bool {
    !hold_saves
        && !matches!(
            crate::persist::opened_save(path),
            crate::persist::Opened::Unreadable { .. }
        )
}

/// The haptics switch in `path`. `off` is the only off; a missing file is
/// on. The temporary sibling counts when the real file is missing, which
/// is a crash between writing it and the rename. A file that is not text
/// is not a setting: the path comes back so the caller can keep those
/// bytes aside, and the switch stays on.
/// `calm.txt`: `on` holds the bats and the low-time colour. Missing is
/// motion on, the same default as a new install.
fn read_calm(path: &std::path::Path) -> (bool, Option<std::path::PathBuf>) {
    match crate::persist::opened_save(path) {
        crate::persist::Opened::Text { text, .. } => (text.trim() == "on", None),
        crate::persist::Opened::Missing => (false, None),
        crate::persist::Opened::Unreadable { path } => (false, Some(path)),
    }
}

fn read_haptics(path: &std::path::Path) -> (bool, Option<std::path::PathBuf>) {
    match crate::persist::opened_save(path) {
        crate::persist::Opened::Text { text, .. } => (text.trim() != "off", None),
        crate::persist::Opened::Missing => (true, None),
        crate::persist::Opened::Unreadable { path } => (true, Some(path)),
    }
}

/// Shake-to-report. `on` / `off` win; a missing file is `default_on`
/// (debug or TestFlight). Anything else is treated as the default.
fn read_shake_report(
    path: &std::path::Path,
    default_on: bool,
) -> (bool, Option<std::path::PathBuf>) {
    match crate::persist::opened_save(path) {
        crate::persist::Opened::Text { text, .. } => match text.trim() {
            "on" => (true, None),
            "off" => (false, None),
            _ => (default_on, None),
        },
        crate::persist::Opened::Missing => (default_on, None),
        crate::persist::Opened::Unreadable { path } => (default_on, Some(path)),
    }
}

/// `user://ghosts/ghosts.txt` as a filesystem path: the app's private data
/// (the best per track is the player's, not playtest data, so it stays out
/// of the runs directory).
fn ghosts_path() -> std::path::PathBuf {
    let dir = ProjectSettings::singleton()
        .globalize_path("user://ghosts")
        .to_string();
    std::path::Path::new(&dir).join(crate::app::GHOSTS_FILE)
}

/// Write the ghosts' text: to a temporary file, then renamed over the old
/// one, so a crash mid-write leaves the last good file. A failure is
/// logged, never fatal.
fn save_ghosts(text: &str) {
    let path = ghosts_path();
    if let Err(e) = write_atomic(&path, text) {
        godot_warn!("racer: could not save {}: {e}", path.display());
    }
}

#[godot_api]
impl Racer {
    /// The platform's frame cap from its power state (0 is none): see the
    /// `device_power` addon. The tighter of it and the project's cap is used
    /// while racing; menus still drop to `frame::IDLE_FPS`.
    /// The directory to keep finished runs in (an absolute path).
    #[func]
    fn set_runs_dir(&mut self, dir: GString) {
        self.runs_dir = dir.to_string();
        if crate::persist::keep_aside_damaged_runs(std::path::Path::new(&self.runs_dir)) > 0 {
            self.g.note_damaged_save();
        }
    }

    /// Called by the scene root after platform save paths are known.
    #[func]
    fn start_opening_demo(&mut self) -> bool {
        let entropy = (Time::singleton().get_unix_time_from_system() * 1e6) as u64;
        self.g.start_opening_demo(entropy)
    }

    #[func]
    fn opening_demo_active(&self) -> bool {
        self.g.demo() && !self.g.broken() && !self.g.bug_overlay()
    }

    #[func]
    fn opening_demo_loading(&self) -> bool {
        self.g.mode == Mode::Building
    }

    #[func]
    fn calm_mode(&self) -> bool {
        self.g.calm
    }

    #[func]
    fn direct_screen_flip(&self) -> bool {
        self.flip_y
    }

    #[func]
    fn set_platform_fps_cap(&mut self, cap: i32) {
        if cap == self.platform_cap {
            return;
        }
        self.platform_cap = cap;
        godot_print!(
            "racer: platform frame cap {cap}, race cap {}",
            tighter_cap(self.project_cap, cap)
        );
    }
}

impl Racer {
    /// Draw the root viewport straight into the window's framebuffer when
    /// the canvas fills the window. By default the Compatibility renderer
    /// draws the canvas into a window-sized render target and then copies
    /// that to the screen: two full-screen passes (2.5 Mpx each on a
    /// 1080x2340 phone) for one scaled texture. Drawn direct, the copy pass
    /// and its render target go (NOTES.md "Direct to screen").
    ///
    /// Godot 4.7.2's direct path has two quirks this works around. It draws
    /// upside down (render targets are drawn flipped and the copy pass is
    /// what flips them back), so `draw` mirrors the texture; the mirroring
    /// is in the draw call, not the node, so input is untouched. And it
    /// ignores the letterbox margin (the canvas lands in the bottom-left
    /// corner), so it is only used while the stretched canvas has none:
    /// called again whenever the window or the buffer changes size.
    ///
    /// Android only, where it was measured; desktops keep the copy (on
    /// Windows, ANGLE already flips the screen).
    fn direct_to_screen(&mut self) {
        self.cross(2);
        if !Os::singleton().has_feature("android") {
            return;
        }
        let Some(window) = self.base().get_window() else {
            return;
        };
        let direct = window.get_final_transform().origin == Vector2::ZERO;
        // The GPU check reads the viewport's image, which a viewport drawn
        // direct to the screen does not have.
        #[cfg(feature = "profiling")]
        let direct = direct && self.gpu_check.is_none();
        if direct == self.flip_y {
            return;
        }
        RenderingServer::singleton()
            .viewport_set_render_direct_to_screen(window.get_viewport_rid(), direct);
        self.flip_y = direct;
        self.redraw.mark();
        self.base_mut().queue_redraw();
        godot_print!("racer: direct to screen {direct}");
    }

    /// Resolve the edition, load the checkpoint, then act on launch flags.
    /// `--racer-layout` verifies the course before starting a timed race.
    fn configure_launch(&mut self) {
        let os = Os::singleton();
        let args: Vec<String> = os
            .get_cmdline_args()
            .as_slice()
            .iter()
            .chain(os.get_cmdline_user_args().as_slice())
            .map(|s| s.to_string())
            .collect();
        // Flags from the args file (`profiling::launch_args`), the only way
        // to hand one to an installed APK.
        #[cfg(feature = "profiling")]
        let args: Vec<String> = args
            .into_iter()
            .chain(crate::profiling::launch_args())
            .collect();
        let dev = crate::cli::DevArgs::parse(&args);
        self.g.tier = crate::tier::Tier::detect(os.has_feature("shareware"), dev.shareware);
        if self.g.tier.is_shareware() {
            godot_print!("racer: shareware edition");
        }
        // A mismatched save is moved aside immediately. Compare it with
        // the effective edition before any launch mode can start a race.
        self.load_progress();

        // A fixed-seed bot run makes on-device profiling captures comparable.
        // This entry point is absent from ordinary builds.
        #[cfg(feature = "profiling")]
        {
            let check = args.iter().any(|a| a == "--racer-gpu-check");
            let seed = args
                .iter()
                .find_map(|a| a.strip_prefix("--racer-profile-seed=")?.parse::<u64>().ok())
                .or(check.then_some(crate::profiling::SEED));
            if let Some(seed) = seed {
                godot_print!("racer-prof: starting demo seed {seed}");
                self.g.fixed_forks = true;
                self.g.start_seed(seed, true);
            }
            if check {
                self.gpu_check = Some((crate::profiling::GpuCheck::default(), 0));
                self.direct_to_screen();
                self.start_check_scene();
            }
        }
        if dev.bench {
            let seconds = dev.bench_seconds.unwrap_or(perf::BENCH_SECONDS);
            self.g.fixed_forks = true;
            self.g.start_seed(perf::BENCH_SEED, true);
            self.bench = Some(perf::Bench::new(seconds));
            godot_print!(
                "racer-bench: starting; seed={} seconds={seconds:.0} renderer={}",
                perf::BENCH_SEED,
                RenderingServer::singleton().get_current_rendering_method()
            );
        }
        #[cfg(debug_assertions)]
        {
            self.hud_shown = dev.perf || dev.bench || Os::singleton().has_feature("mobile");
            let (hud, layer) = perf::Hud::new();
            self.base_mut().add_child(&layer);
            self.hud = Some(hud);
        }
        if let Some(season) = dev.season {
            godot_print!("racer: --racer-season: {season:?}");
            self.g.forced_season = Some(season);
        }
        let Some(arg) = dev.layout else { return };
        let path = ProjectSettings::singleton()
            .globalize_path(&arg)
            .to_string();
        let text = match crate::custom::flag_text(arg, std::path::Path::new(&path)) {
            Ok(text) => text,
            Err(why) => {
                godot_warn!("racer: --racer-layout: {why}");
                return;
            }
        };
        match crate::custom::load(&text, true) {
            Ok((c, note)) => {
                godot_print!("racer: --racer-layout: {note}");
                self.g.start_custom(c);
            }
            Err(why) => {
                godot_warn!("racer: --racer-layout: {why}");
            }
        }
    }

    /// A player for `res://art/audio/<file>.wav`, a child of the node, at
    /// `db`. Imported loops loop by themselves: the generator writes their
    /// loop points into the file (tools/gen_audio.py).
    fn player(&mut self, file: &str, db: f32) -> Option<Gd<AudioStreamPlayer>> {
        let path = format!("res://art/audio/{file}.wav");
        let Some(stream) = ResourceLoader::singleton()
            .load(&path)
            .and_then(|r| r.try_cast::<AudioStream>().ok())
        else {
            godot_warn!("racer: could not load sound {path}");
            return None;
        };
        let mut p = AudioStreamPlayer::new_alloc();
        p.set_stream(&stream);
        p.set_volume_db(db);
        self.base_mut().add_child(&p);
        Some(p)
    }

    fn setup_audio(&mut self) {
        let sfx = Sfx::ALL
            .iter()
            .map(|s| self.player(s.file(), 0.0))
            .collect();
        self.audio = Players {
            sfx,
            engine: self.player(ENGINE_FILE, -80.0),
            drift: self.player(DRIFT_FILE, -80.0),
            ambient: self.player(AMBIENT_FILE, -80.0),
            music: Tune::ALL
                .iter()
                .map(|t| self.player(t.file(), MUSIC_DB))
                .collect(),
        };
    }

    /// Viewport PNG at [`crate::report::SCREENSHOT_PATH`], overwritten each
    /// time so disk use stays one file. Failure is logged; the report still
    /// opens.
    fn capture_bug_screenshot(&mut self) {
        self.cross(2);
        let Some(viewport) = self.base().get_viewport() else {
            godot_warn!("racer: no viewport for the bug screenshot");
            return;
        };
        self.cross(1);
        let Some(texture) = viewport.get_texture() else {
            godot_warn!("racer: no viewport texture for the bug screenshot");
            return;
        };
        self.cross(1);
        let Some(image) = texture.get_image() else {
            godot_warn!("racer: could not read the viewport for the bug screenshot");
            return;
        };
        self.cross(1);
        let err = image.save_png(crate::report::SCREENSHOT_PATH);
        if err != godot::global::Error::OK {
            godot_warn!(
                "racer: could not save {}: {err:?}",
                crate::report::SCREENSHOT_PATH
            );
        }
    }

    /// Send one pulse: to the pad if a pad is what the player is using,
    /// otherwise to the phone. Elsewhere there is nothing to shake.
    fn pulse(&mut self, h: Haptic) {
        let p = h.pulse();
        let mut input = Input::singleton();
        if let Some(pad) = self.pad {
            input
                .start_joy_vibration_ex(pad, p.strength * 0.5, p.strength)
                .duration(p.ms as f32 / 1000.0)
                .done();
        } else if self.handheld {
            input
                .vibrate_handheld_ex()
                .duration_ms(p.ms)
                .amplitude(p.strength)
                .done();
        }
    }

    /// Write a preference file, or leave it alone when [`may_replace_pref`]
    /// says not to. A failure is logged, never fatal.
    fn write_pref(&mut self, path: &std::path::Path, text: &str, what: &str) {
        if self.hold_saves {
            godot_warn!("racer: not writing {what}, a damaged save is still in place");
            return;
        }
        if !may_replace_pref(false, path) {
            godot_warn!("racer: not replacing unreadable {}", path.display());
            return;
        }
        if let Err(e) = write_atomic(path, text) {
            godot_warn!("racer: could not save {what}: {e}");
        }
    }

    /// Write a run file. A failure is logged, never fatal: playtest data is
    /// a nicety, the game goes on. An existing file that is not a run,
    /// including one that is not text, is renamed aside first, and the
    /// write itself is atomic.
    fn save_run(&mut self, name: &str, text: &str) {
        let dir = self.runs_directory();
        // Never over an earlier run: racing a course again asks for the
        // same name (its layout's digest).
        let path = crate::persist::unused_run_path(&dir.join(name));
        if self.hold_saves {
            godot_warn!(
                "racer: not writing {}, a damaged save is still in place",
                path.display()
            );
            return;
        }
        // Not text, or text that is not a run: the same as a cut-off file.
        // `read_to_string` failing used to skip this and overwrite the bytes.
        if path.is_file() && !crate::persist::is_run_file(&path) && !self.keep_aside(&path) {
            return;
        }
        if self.hold_saves {
            return;
        }
        match crate::persist::write_atomic(&path, text) {
            Ok(()) => {
                godot_print!("racer: run saved to {}", path.display());
            }
            Err(e) => {
                godot_warn!("racer: could not save {}: {e}", path.display());
            }
        }
    }

    fn runs_directory(&self) -> std::path::PathBuf {
        let dir = if self.runs_dir.is_empty() {
            ProjectSettings::singleton()
                .globalize_path("user://runs")
                .to_string()
        } else {
            self.runs_dir.clone()
        };
        std::path::PathBuf::from(dir)
    }

    /// Move `path` to a `.corrupt` sidecar. False if it could not be moved:
    /// further saves are held so the bytes stay put.
    fn keep_aside(&mut self, path: &std::path::Path) -> bool {
        match crate::persist::keep_aside(path) {
            Ok(dest) => {
                godot_warn!(
                    "racer: kept damaged {} aside at {}",
                    path.display(),
                    dest.display()
                );
                self.g.note_damaged_save();
                true
            }
            Err(e) => {
                godot_warn!(
                    "racer: could not move {} aside ({e}); not replacing it",
                    path.display()
                );
                self.hold_saves = true;
                self.g.note_damaged_save();
                false
            }
        }
    }

    /// Read the save at `path`. A file that is not text is moved aside
    /// first (and, if that worked, a temporary sibling can still be read).
    /// `None` when there is nothing to read, or the unreadable file could
    /// not be moved — in that case it is still at `path` and must not be
    /// replaced.
    fn take_save(&mut self, path: &std::path::Path) -> Option<(std::path::PathBuf, String)> {
        use crate::persist::Opened;
        match crate::persist::opened_save(path) {
            Opened::Text { path, text } => Some((path, text)),
            Opened::Missing => None,
            Opened::Unreadable { path: bad } => {
                if !self.keep_aside(&bad) {
                    return None;
                }
                match crate::persist::opened_save(path) {
                    Opened::Text { path, text } => Some((path, text)),
                    Opened::Unreadable { path: bad } => {
                        self.keep_aside(&bad);
                        None
                    }
                    Opened::Missing => None,
                }
            }
        }
    }

    fn load_saved_ghosts(&mut self) {
        use racer_sim::ghost::GhostText;
        let Some((path, text)) = self.take_save(&ghosts_path()) else {
            return;
        };
        match racer_sim::ghost::GhostStore::classify(&text, racer_sim::SIM_EPOCH) {
            GhostText::Clean(store) => {
                let (n, older) = (store.len(), store.older_len());
                self.g.load_ghost_store(store);
                godot_print!("racer: {n} ghosts loaded, {older} from another epoch to carry");
            }
            GhostText::Recovered(store) => {
                if !self.keep_aside(&path) {
                    return;
                }
                let clean = store.encode(racer_sim::SIM_EPOCH);
                let live = ghosts_path();
                if let Err(e) = crate::persist::write_atomic(&live, &clean) {
                    godot_warn!("racer: could not rewrite {}: {e}", live.display());
                }
                let n = store.len();
                self.g.load_ghost_store(store);
                godot_print!("racer: {n} ghosts kept from a damaged file");
            }
            GhostText::Damaged => {
                self.keep_aside(&path);
            }
        }
    }

    /// The checkpoint from the last time the app was left mid-race. A file
    /// that is not a checkpoint (cut short, an older format, another epoch,
    /// not text) is kept aside for debugging and not resumed. The player is
    /// told COULD NOT RESUME, not that saved data was damaged: their
    /// ghosts and daily record are untouched.
    fn load_progress(&mut self) {
        use crate::progress::{self, Read};
        let path = user_path(progress::FILE);
        match progress::load(&path) {
            Ok(Read::Checkpoint(c)) if c.tier == self.g.tier => self.g.offer_resume(c),
            Ok(Read::Empty) => {}
            Ok(Read::Aside | Read::Checkpoint(_)) => {
                self.g.note_resume_refused();
                if std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                    if let Err(e) = crate::persist::keep_aside(&path) {
                        godot_warn!("racer: could not keep {} aside: {e}", path.display());
                    }
                }
            }
            Err(e) => {
                self.g.note_resume_refused();
                godot_warn!("racer: could not load {}: {e}", path.display());
            }
        }
    }

    fn save_progress(&mut self, text: &str) {
        let path = user_path(crate::progress::FILE);
        if let Err(e) = crate::progress::save(&path, text) {
            godot_warn!("racer: could not save {}: {e}", path.display());
        }
    }

    fn clear_progress(&mut self) {
        let path = user_path(crate::progress::FILE);
        if let Err(e) = crate::progress::clear(&path) {
            godot_warn!("racer: could not retire {}: {e}", path.display());
        }
    }

    fn load_saved_livery(&mut self) {
        let Some((_, text)) = self.take_save(&user_path(LIVERY_FILE)) else {
            return;
        };
        self.g.load_livery(crate::sprites::Livery::parse(&text));
    }

    fn load_saved_stars(&mut self) {
        use crate::stars::StarText;
        let Some((path, text)) = self.take_save(&user_path(crate::stars::FILE)) else {
            return;
        };
        match crate::stars::Book::classify(&text) {
            StarText::Clean(book) => {
                let n = book.len();
                self.g.load_stars(book);
                if n > 0 {
                    godot_print!("racer: {n} star records loaded");
                }
            }
            StarText::Recovered(book) => {
                if !self.keep_aside(&path) {
                    return;
                }
                let clean = book.encode();
                let live = user_path(crate::stars::FILE);
                if let Err(e) = crate::persist::write_atomic(&live, &clean) {
                    godot_warn!("racer: could not rewrite {}: {e}", live.display());
                }
                let n = book.len();
                self.g.load_stars(book);
                godot_print!("racer: {n} star records kept from a damaged file");
            }
            StarText::Damaged => {
                self.keep_aside(&path);
            }
        }
    }

    fn load_saved_daily(&mut self) {
        use crate::daily::DailyText;
        let Some((path, text)) = self.take_save(&user_path(crate::daily::DAILY_FILE)) else {
            return;
        };
        match DailyRecord::classify(&text) {
            DailyText::Record(_) | DailyText::OtherEpoch => self.g.load_daily(&text),
            DailyText::Damaged => {
                self.keep_aside(&path);
            }
        }
    }

    /// An event's position in the node's space: buffer pixels, after the
    /// window stretch and letterbox.
    fn local(&self, event: Gd<InputEvent>, fallback: Vector2) -> Vector2 {
        let local = self.base().make_input_local(&event);
        if let Ok(t) = local.clone().try_cast::<InputEventScreenTouch>() {
            return t.get_position();
        }
        if let Ok(d) = local.try_cast::<InputEventScreenDrag>() {
            return d.get_position();
        }
        fallback
    }

    /// This frame's intents: the queued events and what is held now.
    fn gather(&mut self) {
        self.cross(1);
        let input = Input::singleton();
        let mut i = std::mem::take(&mut self.intents);
        i.clear();
        i.events.append(&mut self.events);
        self.cross(KEYS.len() as u32);
        i.keys_held.extend(
            KEYS.iter()
                .filter(|(_, k)| input.is_key_pressed(*k))
                .map(|(c, _)| *c),
        );
        self.cross(1);
        let mut stick = 0.0f32;
        for dev in input.get_connected_joypads().iter_shared() {
            let dev = dev as i32;
            // One button query per pad binding, then the two triggers and the stick.
            self.cross(PADS.len() as u32 + 3);
            for (c, b) in PADS {
                if input.is_joy_button_pressed(dev, b) && !i.pads_held.contains(&c) {
                    i.pads_held.push(c);
                }
            }
            if input.get_joy_axis(dev, JoyAxis::TRIGGER_LEFT) > TRIGGER_PULL {
                i.pads_held.push(input::Pad::L2);
            }
            if input.get_joy_axis(dev, JoyAxis::TRIGGER_RIGHT) > TRIGGER_PULL {
                i.pads_held.push(input::Pad::R2);
            }
            let x = input.get_joy_axis(dev, JoyAxis::LEFT_X);
            if x.abs() > stick.abs() {
                stick = x;
            }
        }
        i.stick_x = stick;
        self.cross(1);
        let accel = input.get_accelerometer();
        i.accel = [accel.x, accel.y, accel.z];
        self.cross(2);
        let os = Os::singleton();
        let size = DisplayServer::singleton().window_get_size();
        i.window = (size.x, size.y);
        let window_changed = i.window != self.inset_for;
        if os.has_feature("mobile") {
            // Every frame: a safe rect can change without a resize, and an
            // empty one (insets not ready yet) must not be kept.
            let ds = DisplayServer::singleton();
            let safe = ds.get_display_safe_area();
            let resumed = self.inset_force;
            self.inset_force = false;
            self.inset = self.inset_cache.update(crate::layout::InsetSample {
                window: i.window,
                safe: crate::layout::SafeArea {
                    x: safe.position.x,
                    y: safe.position.y,
                    w: safe.size.x,
                    h: safe.size.y,
                },
                resumed,
                android: os.has_feature("android"),
                dpi: ds.screen_get_dpi(),
            });
        } else if window_changed {
            self.inset = 0;
        }
        if window_changed {
            self.inset_for = i.window;
            self.direct_to_screen();
        }
        i.bottom_inset = self.inset;
        self.cross(3);
        let t = Time::singleton();
        let now = t.get_unix_time_from_system();
        i.entropy = (now * 1e6) as u64 ^ t.get_ticks_usec();
        i.today = Some(crate::daily::day_of(now));
        if !i.events.is_empty() {
            self.redraw.mark();
        }
        self.intents = i;
    }

    fn apply(&mut self, fx: Vec<Effect>) {
        // A panic can land between an effect being queued and being
        // applied. Nothing that touches a file is trusted after that.
        let panicked = crash::panicked();
        for e in fx {
            if panicked && !e.survives_panic() {
                continue;
            }
            match e {
                Effect::SaveControls(modern) => {
                    self.write_pref(
                        &user_path("controls.txt"),
                        if modern { "touch\n" } else { "buttons\n" },
                        "controls",
                    );
                }
                Effect::SaveTouchPad(on) => {
                    self.write_pref(
                        &user_path(TOUCH_PAD_FILE),
                        if on { "on\n" } else { "off\n" },
                        "the touch pad setting",
                    );
                }
                Effect::SaveHaptics(on) => {
                    self.write_pref(
                        &user_path(HAPTICS_FILE),
                        if on { "on\n" } else { "off\n" },
                        "haptics",
                    );
                }
                Effect::SaveSound(on) => {
                    self.write_pref(
                        &user_path(SOUND_FILE),
                        if on { "on\n" } else { "off\n" },
                        "sound",
                    );
                }
                Effect::SaveCalm(on) => {
                    self.write_pref(
                        &user_path(CALM_FILE),
                        if on { "on\n" } else { "off\n" },
                        "calm",
                    );
                }
                Effect::SaveLivery(livery) => {
                    self.write_pref(
                        &user_path(LIVERY_FILE),
                        &format!("{}\n", livery.code()),
                        "the car colour",
                    );
                }
                Effect::SaveShakeReport(on) => {
                    self.write_pref(
                        &user_path(SHAKE_REPORT_FILE),
                        if on { "on\n" } else { "off\n" },
                        "shake to report",
                    );
                }
                Effect::CaptureScreenshot => self.capture_bug_screenshot(),
                Effect::OpenUrl(url) => {
                    self.cross(1);
                    let err = Os::singleton().shell_open(&url);
                    if err != godot::global::Error::OK {
                        godot_warn!("racer: could not open {url}: {err:?}");
                    }
                }
                Effect::Haptic(h) => self.pulse(h),
                Effect::Redraw => self.redraw.mark(),
                Effect::Buffer { w, h } => {
                    self.canvas.resize(w, h);
                    self.cross(1);
                    if let Some(mut window) = self.base().get_window() {
                        self.cross(1);
                        window.set_content_scale_size(Vector2i::new(w, h));
                    }
                    self.direct_to_screen();
                    self.redraw.mark();
                }
                Effect::KeepScreenOn(on) => {
                    self.cross(2);
                    DisplayServer::singleton().screen_set_keep_on(on);
                }
                Effect::Quit => self.leave(),
                Effect::RetireCrash => retire_crash_file(),
                Effect::SaveRun { name, text } => self.save_run(&name, &text),
                Effect::SaveGhosts { text } => {
                    if self.hold_saves {
                        godot_warn!("racer: not writing ghosts, a damaged save is still in place");
                    } else {
                        save_ghosts(&text);
                    }
                }
                Effect::SaveStars { text } => {
                    if self.hold_saves {
                        godot_warn!("racer: not writing stars, a damaged save is still in place");
                    } else {
                        let path = user_path(crate::stars::FILE);
                        if let Err(e) = write_atomic(&path, &text) {
                            godot_warn!("racer: could not save {}: {e}", path.display());
                        }
                    }
                }
                Effect::SaveDaily { text } => {
                    if self.hold_saves {
                        godot_warn!(
                            "racer: not writing the daily, a damaged save is still in place"
                        );
                    } else {
                        let path = user_path(crate::daily::DAILY_FILE);
                        if let Err(e) = write_atomic(&path, &text) {
                            godot_warn!("racer: could not save {}: {e}", path.display());
                        }
                    }
                }
                Effect::SaveProgress(text) => self.save_progress(&text),
                Effect::ClearProgress => self.clear_progress(),
                Effect::Store { file, text } => {
                    let ok = store_layouts_file(file.name(), text.as_deref());
                    self.g.stored(file, ok);
                }
                Effect::CopyText(text) => {
                    self.cross(2);
                    DisplayServer::singleton().clipboard_set(&text);
                }
                Effect::ReadClipboard => {
                    self.cross(2);
                    let text = DisplayServer::singleton().clipboard_get().to_string();
                    let fx = self.g.pasted(&text);
                    self.apply(fx);
                }
                Effect::Sound(sfx) => {
                    let play = self
                        .audio
                        .sfx
                        .get(sfx as usize)
                        .and_then(|p| p.as_ref())
                        .is_some();
                    if play {
                        self.boundary += 1;
                    }
                    if let Some(p) = self
                        .audio
                        .sfx
                        .get_mut(sfx as usize)
                        .and_then(Option::as_mut)
                    {
                        p.play();
                    }
                }
                Effect::Loops(Loops {
                    engine_pitch,
                    engine_volume,
                    drift_volume,
                    ambient_volume,
                }) => {
                    let n = set_loop(&mut self.audio.engine, engine_volume, Some(engine_pitch))
                        + set_loop(&mut self.audio.drift, drift_volume, None)
                        + set_loop(&mut self.audio.ambient, ambient_volume, None);
                    self.boundary += n;
                }
                Effect::Music(tune) => {
                    let mut n = 0;
                    for (t, p) in Tune::ALL.iter().zip(self.audio.music.iter_mut()) {
                        let Some(p) = p else { continue };
                        if Some(*t) == tune {
                            n += 1;
                            if !p.is_playing() {
                                n += 1;
                                p.play();
                            }
                        } else {
                            n += 1;
                            p.stop();
                        }
                    }
                    self.boundary += n;
                }
            }
        }
    }

    /// The GPU check's scene: the profiling run by day, then the same seed
    /// in the Halloween season (another palette, the moon and the bats).
    /// Past the last, nothing.
    #[cfg(feature = "profiling")]
    fn start_check_scene(&mut self) {
        let Some((check, scene)) = self.gpu_check.as_mut() else {
            return;
        };
        let (name, frames, season) = match *scene {
            0 => ("race", 900, crate::season::Season::None),
            1 => ("race-halloween", 900, crate::season::Season::Halloween),
            _ => {
                godot_print!("racer-prof: gpu check done");
                return;
            }
        };
        check.start(name, frames);
        godot_print!("racer-prof: gpu check scene={name} starting");
        if *scene > 0 {
            self.g.forced_season = Some(season);
            self.g.start_seed(self.g.seed, true);
        } else if self.g.forced_season.is_none() {
            self.g.forced_season = Some(season);
        }
    }

    /// Compare the viewport, which now holds the last frame drawn, with
    /// that frame (`profiling::GpuCheck`), and move to the next scene when
    /// this one's report is in.
    #[cfg(feature = "profiling")]
    fn check_screen(&mut self) {
        if !self.gpu_check.as_ref().is_some_and(|(c, _)| c.pending()) {
            return;
        }
        // The frame's place in the viewport's own render target: its
        // stretch and canvas transforms, but not the root window's final
        // transform, which also moves by the letterbox margin; the render
        // target holds only the content area.
        let Some(viewport) = self.base().get_viewport() else {
            return;
        };
        let transform = viewport.get_stretch_transform()
            * viewport.get_canvas_transform()
            * self.base().get_global_transform();
        let origin = transform * Vector2::ZERO;
        let end = transform * Vector2::new(self.canvas.w as f32, self.canvas.h as f32);
        let at = crate::profiling::Placed {
            x: f64::from(origin.x),
            y: f64::from(origin.y),
            w: f64::from(end.x - origin.x),
            h: f64::from(end.y - origin.y),
        };
        let Some(mut image) = viewport.get_texture().and_then(|t| t.get_image()) else {
            return;
        };
        image.convert(Format::RGBA8);
        let (iw, ih) = (image.get_width(), image.get_height());
        let data = image.get_data();
        let Some((check, scene)) = self.gpu_check.as_mut() else {
            return;
        };
        if let Some(report) = check.compare(data.as_slice(), iw, ih, at) {
            godot_print!("{report}");
            *scene += 1;
            self.start_check_scene();
        }
    }

    /// Draw the node through `PALETTE_SHADER`, so the texture can hold
    /// palette indices.
    fn palette_material(&mut self) {
        let mut shader = Shader::new_gd();
        shader.set_code(PALETTE_SHADER);
        let mut material = ShaderMaterial::new_gd();
        material.set_shader(&shader);
        self.base_mut().set_material(&material);
        self.material = Some(material);
    }

    /// Hand the canvas to the GPU: its indices as one byte a pixel (the
    /// image updated in place when the size is unchanged, made anew when it
    /// is not), and its palette to the shader when that changed.
    fn upload(&mut self) {
        let pal = *self.canvas.palette();
        if self.shown_palette != Some(pal) && self.material.is_some() {
            self.boundary += 1;
            if let Some(m) = self.material.as_mut() {
                let colours: PackedColorArray = pal
                    .iter()
                    .map(|c| Color::from_rgba8(c[0], c[1], c[2], c[3]))
                    .collect();
                m.set_shader_parameter("palette", &colours.to_variant());
                self.shown_palette = Some(pal);
            }
        }
        let (w, h) = (self.canvas.w, self.canvas.h);
        let index_len = self.canvas.indices().len();
        let dims = self.image.as_ref().map(|i| (i.get_width(), i.get_height()));
        if dims.is_some() {
            self.cross(2);
        }
        let same =
            dims.is_some_and(|(iw, ih)| iw == w && ih == h) && self.bufs[0].len() == index_len;
        if same {
            self.boundary += 2;
            let indices = self.canvas.indices();
            if let (Some(image), Some(texture)) = (self.image.as_mut(), self.texture.as_mut()) {
                // Into whichever buffer the image is not holding: a new
                // array every frame is allocated, zeroed, filled and freed.
                let buf = &mut self.bufs[self.flip];
                buf.as_mut_slice().copy_from_slice(indices);
                image.set_data(w, h, false, Format::R8, buf);
                self.flip ^= 1;
                texture.update(&*image);
            }
            // Updated in place: the node's drawing commands are as they were.
            return;
        }
        let indices = self.canvas.indices();
        self.bufs = [
            PackedByteArray::from(indices),
            PackedByteArray::from(indices),
        ];
        self.flip = 1;
        self.cross(1);
        if let Some(image) = Image::create_from_data(w, h, false, Format::R8, &self.bufs[0]) {
            self.cross(1);
            self.texture = ImageTexture::create_from_image(&image);
            self.image = Some(image);
        }
        self.cross(1);
        self.base_mut().queue_redraw();
    }
}

/// The frame is uploaded as palette indices (`R8`, a quarter of RGBA's
/// bytes and of the driver's per-upload conversion on Mali); this colours
/// each one from the 16-colour palette `upload` sets. Nearest filtering
/// (project-wide) keeps every sample a whole index.
const PALETTE_SHADER: &str = r#"
shader_type canvas_item;
render_mode unshaded, blend_disabled;

uniform vec4 palette[16];

void fragment() {
	int i = int(texture(TEXTURE, UV).r * 255.0 + 0.5);
	COLOR = palette[clamp(i, 0, 15)];
}
"#;

#[cfg(test)]
mod tests {
    use super::{may_replace_pref, read_haptics, read_shake_report};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("racer-haptics-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn only_a_committed_checkpoint_can_survive_a_restart() {
        use crate::progress::{self, Checkpoint, Read};
        let dir = scratch("progress");
        let path = dir.join(progress::FILE);
        let tmp = path.with_extension("tmp");
        let layout = racer_sim::layout::bundled::layouts().remove(0);
        let (track, _) = racer_sim::layout::race_track(&layout).unwrap();
        let mut run = racer_sim::run::RunState::single(
            layout.hash(),
            track,
            racer_sim::layout::CUSTOM_LOADOUT,
        );
        let take = |r: &racer_sim::run::RunState| {
            Checkpoint::capture(
                r,
                0,
                None,
                Some(layout.to_code().unwrap()),
                Default::default(),
            )
            .unwrap()
        };
        let old = take(&run);
        run.step(racer_sim::input::Input::NEUTRAL);
        let next = take(&run);

        std::fs::write(&tmp, old.encode()).unwrap();
        assert_eq!(progress::load(&path).unwrap(), Read::Empty);
        progress::save(&path, &old.encode()).unwrap();
        assert!(!tmp.exists());
        let loaded = || progress::load(&path).unwrap();
        // A crash before rename leaves either a partial or a complete sibling.
        let pending = next.encode();
        for bytes in [&pending[..pending.len() / 2], &pending] {
            std::fs::write(&tmp, bytes).unwrap();
            assert_eq!(loaded(), Read::Checkpoint(old.clone()));
        }
        // After rename only the new commit counts, even if a later
        // interrupted write leaves a valid older sibling.
        std::fs::rename(&tmp, &path).unwrap();
        assert_eq!(loaded(), Read::Checkpoint(next.clone()));
        std::fs::write(&tmp, old.encode()).unwrap();
        assert_eq!(loaded(), Read::Checkpoint(next.clone()));
        progress::save(&path, &pending).unwrap();
        assert!(!tmp.exists());
        assert_eq!(loaded(), Read::Checkpoint(next.clone()));
        std::fs::write(&tmp, next.encode()).unwrap();
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert_eq!(progress::load(&path).unwrap(), Read::Aside);
        progress::clear(&path).unwrap();
        progress::clear(&path).unwrap();
        assert_eq!(progress::load(&path).unwrap(), Read::Empty);
        assert!(!tmp.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn haptics_off_survives_a_crash_before_the_rename() {
        let dir = scratch("tmp");
        let path = dir.join("haptics.txt");
        assert_eq!(read_haptics(&path), (true, None), "missing is on");
        std::fs::write(path.with_extension("tmp"), "off\n").unwrap();
        assert_eq!(
            read_haptics(&path),
            (false, None),
            "the temporary sibling is the setting that never got renamed"
        );
        std::fs::write(&path, "on\n").unwrap();
        assert!(read_haptics(&path).0);
        std::fs::write(&path, "off\n").unwrap();
        assert!(!read_haptics(&path).0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_haptics_file_is_kept_and_not_replaced() {
        let dir = scratch("bin");
        let path = dir.join("haptics.txt");
        let bytes = [0xff, 0xfe, 0xfd];
        std::fs::write(&path, bytes).unwrap();
        std::fs::write(path.with_extension("tmp"), "off\n").unwrap();
        let (on, bad) = read_haptics(&path);
        assert!(on, "not text is not the word off");
        assert_eq!(bad.as_deref(), Some(path.as_path()));
        assert!(
            !may_replace_pref(false, &path),
            "a new setting must not eat it"
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let aside = crate::persist::keep_aside(&path).unwrap();
        assert_eq!(std::fs::read(&aside).unwrap(), bytes);
        assert_eq!(
            read_haptics(&path),
            (false, None),
            "once the bad file is aside, the temporary sibling is the setting"
        );
        assert!(may_replace_pref(false, &path));
        assert!(
            !may_replace_pref(true, &path),
            "a stuck save blocks the write"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_oversized_crash_report_is_ignored() {
        const MAX_CRASH_BYTES: u64 = 4 * 1024 * 1024;
        let dir = scratch("crash-cap");
        let path = dir.join("crash.txt");
        crate::crash::set_report_file(path.clone());
        assert_eq!(crate::crash::report_file(), Some(path.as_path()));
        let mut g = crate::app::Game::new(Box::new(crate::builder::Inline::new(|_| {
            racer_sim::track::fixtures::drag_strip()
        })));

        let header = "RACER CRASH REPORT\n";
        let mut at_limit = header.to_string();
        at_limit.push_str(&" ".repeat(MAX_CRASH_BYTES as usize - at_limit.len()));
        std::fs::write(&path, &at_limit).unwrap();
        super::find_last_crash(&mut g);
        assert!(g.has_last_crash());

        at_limit.push(' ');
        std::fs::write(&path, &at_limit).unwrap();
        super::find_last_crash(&mut g);
        assert!(!g.has_last_crash());

        std::fs::write(&path, "   \n").unwrap();
        super::find_last_crash(&mut g);
        assert!(!g.has_last_crash());

        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&path);
            std::os::unix::fs::symlink("/dev/zero", &path).unwrap();
            super::find_last_crash(&mut g);
            assert!(!g.has_last_crash());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shake_to_report_missing_file_uses_the_build_default() {
        let dir = scratch("shake");
        let path = dir.join("shake_report.txt");
        assert_eq!(read_shake_report(&path, true), (true, None));
        assert_eq!(read_shake_report(&path, false), (false, None));
        std::fs::write(&path, "off\n").unwrap();
        assert_eq!(read_shake_report(&path, true), (false, None));
        std::fs::write(&path, "on\n").unwrap();
        assert_eq!(read_shake_report(&path, false), (true, None));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
