// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The Anvil contributors (see AUTHORS)
//! Anvil's desktop app (Slint).
//!
//! Developer flags, as in the Qt app (also used for tests and screenshots):
//!   --page N  --open FILE  --load-probe JSON  --batch DIR  --preset ID
//!   --advanced  --forge  --size WxH
//!   --audio-open N  --subs-open N  --edit-preset ID  --filter ID (repeatable)
//!   --drag              show the drop overlay
//!   --encode            press Encode once the file is ready (auto-crop done)
//!   --screenshot PNG    save the window after --shot-delay ms (default 3000)
//!   --quit-when-done    with --encode: quit once the queue is idle
//!
//! Dropping files from a file manager: Slint's winit backend does not pass
//! drops from other apps on yet, so Anvil listens to winit's own file-drop
//! events, which winit 0.30 has on X11 only. On a Wayland desktop Anvil
//! therefore runs through XWayland, unless ANVIL_WAYLAND=1 is set (native
//! Wayland, no drops). Built with `--features qt`, Slint's Qt backend
//! handles drops itself, on Wayland too.

mod controller;
mod ui;

use std::rc::Rc;
use std::time::Duration;

use slint::ComponentHandle;

slint::include_modules!();

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn has(name: &str) -> bool {
    std::env::args().any(|a| a == name)
}

/// On a Wayland desktop, use XWayland so file drops from other apps work.
#[cfg(not(feature = "qt"))]
fn choose_backend() -> Result<(), slint::PlatformError> {
    use slint::winit_030::winit::event_loop::EventLoop;
    use slint::winit_030::winit::platform::x11::EventLoopBuilderExtX11;
    use slint::winit_030::SlintEvent;
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let x11 = std::env::var_os("DISPLAY").is_some();
    if std::env::var_os("SLINT_BACKEND").is_some()
        || std::env::var_os("ANVIL_WAYLAND").is_some()
        || !(wayland && x11)
    {
        return Ok(());
    }
    let mut builder = EventLoop::<SlintEvent>::with_user_event();
    builder.with_x11();
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_event_loop_builder(builder)
        .select()
}

#[cfg(feature = "qt")]
fn choose_backend() -> Result<(), slint::PlatformError> {
    if std::env::var_os("SLINT_BACKEND").is_none() {
        slint::BackendSelector::new()
            .backend_name("qt".into())
            .select()?;
    }
    Ok(())
}

/// Run `f` every 250 ms until it returns true.
fn when(f: impl Fn() -> bool + 'static) {
    let timer = Rc::new(slint::Timer::default());
    let keep = timer.clone();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(250),
        move || {
            if f() {
                keep.stop();
            }
        },
    );
    std::mem::forget(timer);
}

/// The family fontconfig picks for a generic name ("monospace").
fn font_family(generic: &str) -> Option<String> {
    let out = std::process::Command::new("fc-match")
        .args(["-f", "%{family[0]}", generic])
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !name.is_empty()).then_some(name)
}

fn job_ready() -> bool {
    controller::read_job(|j| j.loaded && !j.busy && !j.steps.is_empty()).unwrap_or(false)
}

fn queue_idle() -> bool {
    controller::read_queue(|q| q.active == 0 && q.waiting == 0).unwrap_or(false)
}

fn save_screenshot(ui: &AppWindow, out: &str) {
    match ui.window().take_snapshot() {
        Ok(buf) => {
            if let Err(e) = image::save_buffer(
                out,
                buf.as_bytes(),
                buf.width(),
                buf.height(),
                image::ExtendedColorType::Rgba8,
            ) {
                eprintln!("could not save {out}: {e}");
            }
        }
        Err(e) => eprintln!("could not take a screenshot: {e}"),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    anvil_core::paths::prepare_vapoursynth_env();
    // Presets and the queue from when Anvil was called Reelforge.
    let home = std::env::var("HOME").ok();
    anvil_core::paths::migrate_from_reelforge(home.as_deref());
    choose_backend()?;
    // Lets a Wayland desktop match the window to the menu entry and its icon
    // (on X11 the window class is the program name, anvil-gui, which the
    // .desktop file's StartupWMClass names).
    let _ = slint::set_xdg_app_id("io.github.anvil_video.Anvil");

    let ui = AppWindow::new()?;
    if let Some(mono) = font_family("monospace") {
        ui.global::<Tokens>().set_mono(mono.into());
    }
    ui.global::<Job>()
        .set_version(env!("CARGO_PKG_VERSION").into());
    let weak = ui.as_weak();
    controller::init(move || {
        if let Some(ui) = weak.upgrade() {
            ui::refresh(&ui);
        }
    });
    ui::connect(&ui);
    ui::hook_native_drops(&ui);
    ui::refresh(&ui);

    if let Some(size) = arg("--size") {
        if let Some((w, h)) = size.split_once('x') {
            if let (Ok(w), Ok(h)) = (w.parse::<f32>(), h.parse::<f32>()) {
                ui.window().set_size(slint::LogicalSize::new(w, h));
            }
        }
    }
    if let Some(id) = arg("--preset") {
        controller::with_job(|j| j.choose(&id));
    }
    if let Some(f) = arg("--open") {
        controller::with_job(|j| j.open(&f));
    }
    if let Some(f) = arg("--load-probe") {
        controller::with_job(|j| j.load(&f));
    }
    if let Some(d) = arg("--batch") {
        controller::with_job(|j| j.batch(&d));
    }
    let app = ui.global::<App>();
    if has("--advanced") {
        app.set_advanced(true);
    }
    if has("--forge") {
        // For this run only (not saved).
        ui.global::<Prefs>().set_forge(true);
        controller::with_prefs(|p| p.forge = true);
    }
    if let Some(n) = arg("--page").and_then(|n| n.parse().ok()) {
        app.set_page(n);
    }
    if let Some(n) = arg("--audio-open").and_then(|n| n.parse().ok()) {
        app.set_audio_open(n);
    }
    if let Some(n) = arg("--subs-open").and_then(|n| n.parse().ok()) {
        app.set_subs_open(n);
    }
    if let Some(id) = arg("--edit-preset") {
        controller::with_editor(|e| e.start(&id));
    }
    if has("--drag") {
        app.set_native_drag(true);
    }
    let filters: Vec<String> = std::env::args()
        .collect::<Vec<_>>()
        .windows(2)
        .filter(|w| w[0] == "--filter")
        .map(|w| w[1].clone())
        .collect();
    if !filters.is_empty() {
        when(move || {
            if !job_ready() {
                return false;
            }
            for f in &filters {
                controller::with_job(|j| j.filteradd(f));
            }
            true
        });
    }

    let encode = has("--encode");
    let quit_when_done = has("--quit-when-done");
    let shot = arg("--screenshot");
    if encode {
        let weak = ui.as_weak();
        when(move || {
            if !job_ready() {
                return false;
            }
            if let Some(ui) = weak.upgrade() {
                ui::encode_now(&ui);
                if quit_when_done {
                    let weak = ui.as_weak();
                    let shot = shot.clone();
                    when(move || {
                        if !queue_idle() {
                            return false;
                        }
                        if let (Some(ui), Some(out)) = (weak.upgrade(), shot.as_deref()) {
                            save_screenshot(&ui, out);
                        }
                        let _ = slint::quit_event_loop();
                        true
                    });
                }
            }
            true
        });
    }
    if let Some(out) = arg("--screenshot").filter(|_| !quit_when_done) {
        let delay = arg("--shot-delay")
            .and_then(|d| d.parse().ok())
            .unwrap_or(3000);
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(delay), move || {
            if let Some(ui) = weak.upgrade() {
                save_screenshot(&ui, &out);
            }
            let _ = slint::quit_event_loop();
        });
    }

    ui.run()?;
    // Stop running jobs and record them as interrupted, to retry next time.
    if let Some(r) = controller::queue::runner() {
        r.shutdown();
    }
    let _ = std::fs::remove_dir_all(controller::job::preview_dir());
    Ok(())
}
