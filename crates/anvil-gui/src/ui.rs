// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The Anvil contributors (see AUTHORS)
//! Glue between the controllers and the Slint UI.
//!
//! [`refresh`] copies the controllers into the UI's globals after every
//! change, splitting the controllers' text rows into Slint models. Each
//! property is only set when its source text changed, so lists are not
//! rebuilt (and edit fields not reset) on unrelated updates.
//! [`connect`] wires every UI callback to its controller method.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, VecModel};

use crate::controller::{
    read_editor, read_job, read_prefs, read_queue, with_editor, with_job, with_prefs, with_queue,
};
use crate::{
    App, AppWindow, AudioRow, Badge, ChainRow, ChapterRow, Editor, FieldCell, FieldPair, HwRow,
    Job, Opt, OptCell, OptGroup, OptPair, PluginRow, Prefs, PresetRow, Queue, QueueRow, RuleRow,
    Step, SubRow, ToolRow, Util,
};

fn rows(s: &str) -> Vec<Vec<&str>> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split('\n').map(|l| l.split('\t').collect()).collect()
}

fn col<'a>(r: &[&'a str], i: usize) -> &'a str {
    r.get(i).copied().unwrap_or("")
}

fn flag(r: &[&str], i: usize) -> bool {
    col(r, i) == "1"
}

fn int(r: &[&str], i: usize) -> i32 {
    col(r, i).trim().parse().unwrap_or(0)
}

fn ss(s: &str) -> SharedString {
    SharedString::from(s)
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

fn opt(value: &str, label: &str) -> Opt {
    Opt {
        value: ss(value),
        label: ss(label),
    }
}

/// `file:///tmp/x.png` (or a plain path) as a path.
fn url_path(url: &str) -> PathBuf {
    PathBuf::from(url.strip_prefix("file://").unwrap_or(url))
}

/// Remembers what was last copied into each UI property.
#[derive(Default)]
struct Seen {
    hashes: HashMap<&'static str, u64>,
    thumbs: HashMap<String, Image>,
}

impl Seen {
    /// True (and remembered) when `value` differs from last time.
    fn changed<T: Hash + ?Sized>(&mut self, key: &'static str, value: &T) -> bool {
        let mut h = DefaultHasher::new();
        value.hash(&mut h);
        let h = h.finish();
        self.hashes.insert(key, h) != Some(h)
    }

    fn thumb(&mut self, url: &str) -> Option<Image> {
        if url.is_empty() {
            return None;
        }
        if let Some(i) = self.thumbs.get(url) {
            return Some(i.clone());
        }
        let img = Image::load_from_path(&url_path(url)).ok()?;
        self.thumbs.insert(url.to_string(), img.clone());
        Some(img)
    }
}

thread_local! {
    static SEEN: RefCell<Seen> = RefCell::new(Seen::default());
}

/// Copy every controller into the UI.
pub fn refresh(ui: &AppWindow) {
    SEEN.with(|seen| {
        let mut seen = seen.borrow_mut();
        let _ = read_prefs(|p| ui.global::<Prefs>().set_forge(p.forge));
        let _ = read_job(|j| refresh_job(ui, j, &mut seen));
        let _ = read_queue(|q| refresh_queue(ui, q, &mut seen));
        let _ = read_editor(|e| refresh_editor(ui, e, &mut seen));
    });
}

macro_rules! simple {
    ($g:expr, $src:expr, $($name:ident),*) => {
        $( paste_set!($g, $src, $name); )*
    };
}
macro_rules! paste_set {
    ($g:expr, $src:expr, status) => {
        $g.set_status(ss(&$src.status))
    };
    ($g:expr, $src:expr, error) => {
        $g.set_error(ss(&$src.error))
    };
    ($g:expr, $src:expr, summary) => {
        $g.set_summary(ss(&$src.summary))
    };
    ($g:expr, $src:expr, crop) => {
        $g.set_crop(ss(&$src.crop))
    };
    ($g:expr, $src:expr, busy) => {
        $g.set_busy($src.busy)
    };
    ($g:expr, $src:expr, loaded) => {
        $g.set_loaded($src.loaded)
    };
    ($g:expr, $src:expr, scanning) => {
        $g.set_scanning($src.scanning)
    };
    ($g:expr, $src:expr, frameinfo) => {
        $g.set_frameinfo(ss(&$src.frameinfo))
    };
    ($g:expr, $src:expr, framebusy) => {
        $g.set_framebusy($src.framebusy)
    };
    ($g:expr, $src:expr, framesource) => {
        $g.set_framesource($src.framesource)
    };
    ($g:expr, $src:expr, srcw) => {
        $g.set_srcw($src.srcw)
    };
    ($g:expr, $src:expr, srch) => {
        $g.set_srch($src.srch)
    };
    ($g:expr, $src:expr, cropl) => {
        $g.set_cropl($src.cropl)
    };
    ($g:expr, $src:expr, cropr) => {
        $g.set_cropr($src.cropr)
    };
    ($g:expr, $src:expr, cropt) => {
        $g.set_cropt($src.cropt)
    };
    ($g:expr, $src:expr, cropb) => {
        $g.set_cropb($src.cropb)
    };
    ($g:expr, $src:expr, duration) => {
        $g.set_duration($src.duration as f32)
    };
    ($g:expr, $src:expr, hdr) => {
        $g.set_hdr($src.hdr)
    };
    ($g:expr, $src:expr, origin) => {
        $g.set_origin(ss(&$src.origin))
    };
    ($g:expr, $src:expr, copying) => {
        $g.set_copying($src.copying)
    };
    ($g:expr, $src:expr, chaptermode) => {
        $g.set_chaptermode(ss(&$src.chaptermode))
    };
    ($g:expr, $src:expr, chaptersummary) => {
        $g.set_chaptersummary(ss(&$src.chaptersummary))
    };
    ($g:expr, $src:expr, vsversion) => {
        $g.set_vsversion(ss(&$src.vsversion))
    };
    ($g:expr, $src:expr, scriptmode) => {
        $g.set_scriptmode(ss(&$src.scriptmode))
    };
    ($g:expr, $src:expr, filtersource) => {
        $g.set_filtersource(ss(&$src.filtersource))
    };
    ($g:expr, $src:expr, estimate) => {
        $g.set_estimate(ss(&$src.estimate))
    };
    ($g:expr, $src:expr, estimating) => {
        $g.set_estimating($src.estimating)
    };
    ($g:expr, $src:expr, script) => {
        $g.set_script(ss(&$src.script))
    };
}

fn refresh_job(ui: &AppWindow, j: &crate::controller::Job, seen: &mut Seen) {
    let g = ui.global::<Job>();
    simple!(
        g,
        j,
        status,
        error,
        summary,
        crop,
        busy,
        loaded,
        scanning,
        frameinfo,
        framebusy,
        framesource,
        srcw,
        srch,
        cropl,
        cropr,
        cropt,
        cropb,
        duration,
        hdr,
        origin,
        copying,
        chaptermode,
        chaptersummary,
        vsversion,
        scriptmode,
        filtersource,
        estimate,
        estimating,
        script
    );
    g.set_source_name(ss(Path::new(&j.source)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
        .as_str()));
    let rules: Vec<&str> = j.rules.split('\n').filter(|l| !l.is_empty()).collect();
    g.set_rules(ss(&rules.join(", ")));

    if seen.changed("job.frame", &j.frame) {
        match (!j.frame.is_empty())
            .then(|| Image::load_from_path(&url_path(&j.frame)).ok())
            .flatten()
        {
            Some(img) => {
                g.set_frame(img);
                g.set_has_frame(true);
            }
            None => {
                g.set_frame(Image::default());
                g.set_has_frame(false);
            }
        }
    }
    if seen.changed("job.badges", &j.badges) {
        g.set_badges(model(
            j.badges
                .split('\n')
                .filter(|l| !l.is_empty())
                .map(|b| Badge {
                    text: ss(b),
                    warm: b.contains("Dolby Vision") || b.contains("HDR"),
                })
                .collect(),
        ));
    }
    if seen.changed("job.warnings", &j.warnings) {
        g.set_warnings(model(
            j.warnings
                .split('\n')
                .filter(|l| !l.is_empty())
                .map(ss)
                .collect(),
        ));
    }
    if seen.changed("job.steps", &j.steps) {
        g.set_steps(model(
            rows(&j.steps)
                .iter()
                .map(|r| Step {
                    title: ss(col(r, 0)),
                    command: ss(col(r, 1)),
                })
                .collect(),
        ));
    }
    if seen.changed("job.presets", &(&j.presets, &j.preset)) {
        let list = rows(&j.presets);
        let preset_row = |r: &Vec<&str>| PresetRow {
            id: ss(col(r, 0)),
            name: ss(col(r, 1)),
            description: ss(col(r, 2)),
            origin: ss(col(r, 3)),
            unavailable: ss(col(r, 4)),
        };
        g.set_presets(model(list.iter().map(preset_row).collect()));
        // Presets whose encoder this machine cannot use are hidden (unless
        // "Show them"); the preset in use always shows.
        g.set_listed_presets(model(
            list.iter()
                .filter(|r| col(r, 4).is_empty() || col(r, 0) == j.preset)
                .map(preset_row)
                .collect(),
        ));
        // Only presets this machine can encode with (and the one in use).
        g.set_usable_presets(model(
            list.iter()
                .filter(|r| col(r, 4).is_empty() || col(r, 0) == j.preset)
                .map(|r| opt(col(r, 0), col(r, 1)))
                .collect(),
        ));
        g.set_hidden_presets(
            list.iter()
                .filter(|r| !col(r, 4).is_empty() && col(r, 0) != j.preset)
                .count() as i32,
        );
        let desc = list
            .iter()
            .find(|r| col(r, 0) == j.preset)
            .map(|r| col(r, 2))
            .unwrap_or("");
        g.set_preset_description(ss(desc));
        let app = ui.global::<App>();
        if app.get_selected_preset().is_empty() || seen.changed("job.preset", &j.preset) {
            app.set_selected_preset(ss(&j.preset));
        }
        g.set_preset(ss(&j.preset));
    }
    if seen.changed("job.tools", &j.tools) {
        let list = rows(&j.tools);
        g.set_tools_found(list.iter().filter(|r| col(r, 1) == "ok").count() as i32);
        g.set_tools_missing(list.iter().filter(|r| col(r, 1) == "missing").count() as i32);
        g.set_tools(model(
            list.iter()
                .map(|r| ToolRow {
                    name: ss(col(r, 0)),
                    state: ss(col(r, 1)),
                    version: ss(col(r, 2)),
                    purpose: ss(col(r, 3)),
                })
                .collect(),
        ));
    }
    if seen.changed("job.hardware", &j.hardware) {
        let list = rows(&j.hardware);
        g.set_hardware_usable(list.iter().filter(|r| flag(r, 1)).count() as i32);
        g.set_hardware(model(
            list.iter()
                .map(|r| HwRow {
                    name: ss(col(r, 0)),
                    usable: flag(r, 1),
                    summary: ss(col(r, 2)),
                })
                .collect(),
        ));
    }
    if seen.changed("job.audio", &j.audio) {
        g.set_audio(model(
            rows(&j.audio)
                .iter()
                .map(|r| AudioRow {
                    label: ss(col(r, 0)),
                    target: ss(col(r, 1)),
                    bitrate: int(r, 2),
                    channels: int(r, 3),
                    delay: int(r, 4),
                    normalise: flag(r, 5),
                    source: ss(col(r, 6)),
                    title: ss(col(r, 7)),
                    max_channels: int(r, 8),
                    dts_core: flag(r, 9),
                    is_default: flag(r, 10),
                })
                .collect(),
        ));
    }
    if seen.changed("job.audiosources", &j.audiosources) {
        g.set_audiosources(model(
            rows(&j.audiosources)
                .iter()
                .map(|r| opt(col(r, 0), &format!("Add {}", col(r, 1))))
                .collect(),
        ));
    }
    if seen.changed("job.subs", &j.subs) {
        g.set_subs(model(
            rows(&j.subs)
                .iter()
                .map(|r| SubRow {
                    label: ss(col(r, 0)),
                    language: ss(col(r, 1)),
                    title: ss(col(r, 2)),
                    is_default: flag(r, 3),
                    forced: flag(r, 4),
                    forced_only: flag(r, 5),
                    can_forced_only: flag(r, 6),
                    can_ocr: flag(r, 7),
                    ocr: flag(r, 8),
                })
                .collect(),
        ));
    }
    if seen.changed("job.subsources", &j.subsources) {
        g.set_subsources(model(
            rows(&j.subsources)
                .iter()
                .map(|r| opt(col(r, 0), &format!("Add {}", col(r, 1))))
                .collect(),
        ));
    }
    if seen.changed("job.chapters", &j.chapters) {
        g.set_chapters(model(
            rows(&j.chapters)
                .iter()
                .map(|r| ChapterRow {
                    time: ss(col(r, 0)),
                    title: ss(col(r, 1)),
                })
                .collect(),
        ));
    }
    if seen.changed("job.titles", &j.titles) {
        let list = rows(&j.titles);
        g.set_titles(model(
            list.iter()
                .map(|r| {
                    let main = if flag(r, 2) { "  · main title" } else { "" };
                    opt(col(r, 0), &format!("{}{main}", col(r, 1)))
                })
                .collect(),
        ));
        let open = list
            .iter()
            .find(|r| flag(r, 3))
            .map(|r| col(r, 0))
            .unwrap_or("");
        g.set_open_title(ss(open));
    }
    if seen.changed("job.chain", &j.chain) {
        g.set_chain(model(
            rows(&j.chain)
                .iter()
                .map(|r| {
                    let setting = col(r, 2);
                    let (w, h) = setting.split_once('x').unwrap_or((setting, ""));
                    ChainRow {
                        kind: ss(col(r, 0)),
                        label: ss(col(r, 1)),
                        setting: ss(setting),
                        width: ss(w),
                        height: ss(h),
                    }
                })
                .collect(),
        ));
    }
    if seen.changed("job.catalogue", &j.catalogue) {
        g.set_catalogue(model(
            rows(&j.catalogue)
                .iter()
                .map(|r| opt(col(r, 0), &format!("Add {}: {}", col(r, 1), col(r, 2))))
                .collect(),
        ));
    }
    if seen.changed("job.plugins", &j.plugins) {
        let list = rows(&j.plugins);
        g.set_plugins_missing(list.iter().filter(|r| col(r, 1) == "0").count() as i32);
        g.set_plugins(model(
            list.iter()
                .map(|r| PluginRow {
                    name: ss(col(r, 0)),
                    state: ss(col(r, 1)),
                    hint: ss(col(r, 2)),
                })
                .collect(),
        ));
    }
}

fn refresh_queue(ui: &AppWindow, q: &crate::controller::Queue, seen: &mut Seen) {
    let g = ui.global::<Queue>();
    g.set_held(q.held);
    g.set_active(q.active);
    g.set_waiting(q.waiting);
    g.set_notice(ss(&q.notice));
    if !seen.changed("queue", &(&q.rows, &q.live)) {
        return;
    }
    // id -> (fraction, step, detail, "done/total")
    let live: HashMap<&str, Vec<&str>> = rows(&q.live)
        .into_iter()
        .map(|r| (col(&r, 0), r[1.min(r.len())..].to_vec()))
        .collect();
    let list = rows(&q.rows);
    g.set_finished(
        list.iter()
            .filter(|r| matches!(col(r, 3), "done" | "cancelled"))
            .count() as i32,
    );
    let out: Vec<QueueRow> = list
        .iter()
        .map(|r| {
            let l = live.get(col(r, 0));
            let thumb = seen.thumb(col(r, 6));
            QueueRow {
                id: int(r, 0),
                title: ss(col(r, 1)),
                preset: ss(col(r, 2)),
                status: ss(col(r, 3)),
                badges: ss(col(r, 4)),
                output: ss(col(r, 5)),
                has_thumb: thumb.is_some(),
                thumb: thumb.unwrap_or_default(),
                message: ss(col(r, 7).split('\n').next().unwrap_or("")),
                verify: ss(col(r, 8)),
                has_live: l.is_some(),
                fraction: l.map_or(0.0, |l| col(l, 0).parse().unwrap_or(0.0)),
                step: ss(l.map_or("", |l| col(l, 1))),
                detail: ss(l.map_or("", |l| col(l, 2))),
                steps: ss(&l.map_or(String::new(), |l| col(l, 3).replace('/', " of "))),
            }
        })
        .collect();
    // Update rows in place when the list keeps its shape, so a card's open
    // "Details" stays open while progress ticks.
    let current = g.get_rows();
    if let Some(vm) = current.as_any().downcast_ref::<VecModel<QueueRow>>() {
        if vm.row_count() == out.len() {
            for (i, r) in out.into_iter().enumerate() {
                vm.set_row_data(i, r);
            }
            return;
        }
    }
    g.set_rows(model(out));
}

fn cell(r: &[&str]) -> FieldCell {
    FieldCell {
        path: ss(col(r, 0)),
        label: ss(col(r, 1)),
        kind: ss(col(r, 2)),
        value: ss(col(r, 3)),
        options: model(
            col(r, 4)
                .split('|')
                .filter(|o| !o.is_empty())
                .map(|o| {
                    let (v, l) = o.split_once('=').unwrap_or((o, o));
                    opt(v, l)
                })
                .collect(),
        ),
    }
}

fn opt_cell(r: &[&str]) -> OptCell {
    let kind = col(r, 3);
    let default = col(r, 5);
    let mut choices = vec![opt("", &format!("Default ({default})"))];
    if kind == "choice" {
        choices.extend(
            col(r, 6)
                .split('|')
                .filter(|c| !c.is_empty())
                .map(|c| opt(c, c)),
        );
    } else {
        choices.push(opt("on", "On"));
        choices.push(opt("off", "Off"));
    }
    OptCell {
        flag: ss(col(r, 0)),
        label: ss(col(r, 1)),
        kind: ss(kind),
        value: ss(col(r, 4)),
        default: ss(default),
        choices: model(choices),
        description: ss(col(r, 9)),
    }
}

fn refresh_editor(ui: &AppWindow, e: &crate::controller::Editor, seen: &mut Seen) {
    let g = ui.global::<Editor>();
    g.set_base(ss(&e.base));
    g.set_dirty(e.dirty);
    g.set_active(e.active);
    g.set_message(ss(&e.message));
    g.set_suggested(ss(&e.suggested));
    g.set_optencoder(ss(&e.optencoder));
    g.set_other(ss(&e.other));
    if seen.changed("editor.preview", &e.preview) {
        g.set_preview_lines(e.preview.lines().count() as i32);
        g.set_preview(ss(&e.preview));
    }
    if seen.changed("editor.fields", &e.fields) {
        let list = rows(&e.fields);
        let encoder = list
            .iter()
            .find(|r| col(r, 0) == "video.encoder")
            .map(|r| col(r, 3))
            .filter(|v| !v.is_empty())
            .unwrap_or("x265");
        g.set_draft_encoder(ss(encoder));
        let shown: Vec<&Vec<&str>> = list
            .iter()
            .filter(|r| col(r, 5).is_empty() || col(r, 5) == encoder)
            .collect();
        // Two per row; the description has a row to itself.
        let mut pairs = Vec::new();
        let mut i = 0;
        while i < shown.len() {
            let a = shown[i];
            if col(a, 0) == "description" {
                pairs.push(FieldPair {
                    a: cell(a),
                    b: cell(&[]),
                    has_b: false,
                    wide: true,
                });
                i += 1;
                continue;
            }
            match shown.get(i + 1).filter(|b| col(b, 0) != "description") {
                Some(b) => {
                    pairs.push(FieldPair {
                        a: cell(a),
                        b: cell(b),
                        has_b: true,
                        wide: false,
                    });
                    i += 2;
                }
                None => {
                    pairs.push(FieldPair {
                        a: cell(a),
                        b: cell(&[]),
                        has_b: false,
                        wide: false,
                    });
                    i += 1;
                }
            }
        }
        g.set_fields(model(pairs));
    }
    if seen.changed("editor.options", &e.options) {
        let list = rows(&e.options);
        g.set_options_changed(list.iter().filter(|r| !col(r, 4).is_empty()).count() as i32);
        let mut groups: Vec<(String, Vec<&Vec<&str>>)> = Vec::new();
        for r in &list {
            let name = col(r, 2);
            match groups.iter_mut().find(|(n, _)| n == name) {
                Some((_, v)) => v.push(r),
                None => groups.push((name.to_string(), vec![r])),
            }
        }
        g.set_option_groups(model(
            groups
                .into_iter()
                .map(|(name, items)| OptGroup {
                    name: ss(&name),
                    pairs: model(
                        items
                            .chunks(2)
                            .map(|c| OptPair {
                                a: opt_cell(c[0]),
                                b: c.get(1).map_or_else(|| opt_cell(&[]), |b| opt_cell(b)),
                                has_b: c.len() > 1,
                            })
                            .collect(),
                    ),
                })
                .collect(),
        ));
    }
    if seen.changed("editor.rules", &e.rules) {
        g.set_rules(model(
            rows(&e.rules)
                .iter()
                .map(|r| RuleRow {
                    name: ss(col(r, 0)),
                    resolution: ss(col(r, 1)),
                    hdr: ss(col(r, 2)),
                    dv: ss(col(r, 3)),
                    interlaced: ss(col(r, 4)),
                    longer: ss(col(r, 5)),
                    shorter: ss(col(r, 6)),
                    larger: ss(col(r, 7)),
                    settings: ss(col(r, 8)),
                    filters: ss(col(r, 9)),
                    when: ss(col(r, 10)),
                })
                .collect(),
        ));
    }
}

// ---- Dialogs -------------------------------------------------------------------

enum Pick {
    File(
        &'static str,
        &'static [(&'static str, &'static [&'static str])],
    ),
    Folder(&'static str),
    Save(&'static str, &'static str),
}

/// Show a desktop file dialog (xdg-desktop-portal) off the UI thread and
/// hand the chosen path to `done` on the UI thread.
fn dialog(kind: Pick, done: impl FnOnce(String) + Send + 'static) {
    std::thread::spawn(move || {
        let picked = match kind {
            Pick::File(title, filters) => {
                let mut d = rfd::FileDialog::new().set_title(title);
                for (name, exts) in filters {
                    d = d.add_filter(*name, exts);
                }
                d.pick_file()
            }
            Pick::Folder(title) => rfd::FileDialog::new().set_title(title).pick_folder(),
            Pick::Save(title, name) => rfd::FileDialog::new()
                .set_title(title)
                .set_file_name(name)
                .add_filter("Matroska XML", &["xml"])
                .add_filter("OGM text", &["txt"])
                .save_file(),
        };
        if let Some(p) = picked {
            let p = p.to_string_lossy().into_owned();
            let _ = slint::invoke_from_event_loop(move || done(p));
        }
    });
}

const VIDEO: &[(&str, &[&str])] = &[
    ("Video files", &["mkv", "m2ts", "mts", "mp4", "ts"]),
    ("Blu-ray or DVD", &["bdmv", "IFO"]),
    ("All files", &["*"]),
];
const SUBS: &[(&str, &[&str])] = &[
    ("Subtitles", &["srt", "ass", "ssa", "sup", "idx"]),
    ("All files", &["*"]),
];
const CHAPTERS: &[(&str, &[&str])] = &[("Chapters", &["xml", "txt"]), ("All files", &["*"])];

// ---- Callbacks -----------------------------------------------------------------

/// Encode: queue the job and start the queue straight away.
pub fn encode_now(ui: &AppWindow) {
    if with_job(|j| j.enqueue()) {
        with_queue(|q| q.start());
        ui.global::<App>().set_page(1);
    }
}

pub fn connect(ui: &AppWindow) {
    let weak = ui.as_weak();
    ui.on_encode_now(move || {
        if let Some(ui) = weak.upgrade() {
            encode_now(&ui);
        }
    });

    ui.global::<Util>()
        .on_option_label(|options, value| option_label(options.iter(), &value));
    ui.global::<Prefs>()
        .on_set_forge(|on| with_prefs(|p| p.setforge(on)));

    let j = ui.global::<Job>();
    j.on_open(|p| with_job(|j| j.open(&p)));
    j.on_choose(|id| with_job(|j| j.choose(&id)));
    j.on_reloadpresets(|id| with_job(|j| j.reloadpresets(&id)));
    j.on_estimatetime(|| with_job(|j| j.estimatetime()));
    j.on_estimatestop(|| with_job(|j| j.estimatestop()));
    j.on_autocrop(|| with_job(|j| j.autocrop()));
    j.on_setcrop(|l, r, t, b| with_job(|j| j.setcrop(l, r, t, b)));
    j.on_preview(|pos, filtered| with_job(|j| j.preview(pos as f64, filtered)));
    j.on_reorder(|a, b| with_job(|j| j.reorder(a, b)));
    j.on_enqueue(|| with_job(|j| j.enqueue()));
    j.on_scan(|| with_job(|j| j.scan()));
    j.on_describe(|id| ss(&read_job(|j| j.describe(&id)).unwrap_or_default()));
    j.on_preset_origin(|id| {
        ss(&read_job(|j| {
            rows(&j.presets)
                .iter()
                .find(|r| col(r, 0) == id.as_str())
                .map(|r| col(r, 3).to_string())
                .unwrap_or_default()
        })
        .unwrap_or_default())
    });
    j.on_dismiss(|| with_job(|j| j.dismiss()));
    j.on_stop(|| with_job(|j| j.stop()));
    j.on_filteradd(|id| with_job(|j| j.filteradd(&id)));
    j.on_filterremove(|i| with_job(|j| j.filterremove(i)));
    j.on_filtermove(|a, b| with_job(|j| j.filtermove(a, b)));
    j.on_filterset(|i, k, v| with_job(|j| j.filterset(i, &k, &v)));
    j.on_setsource(|id| with_job(|j| j.setsource(&id)));
    j.on_scriptuse(|t| with_job(|j| j.scriptuse(&t)));
    j.on_scriptreset(|| with_job(|j| j.scriptreset()));
    j.on_pluginscan(|| with_job(|j| j.pluginscan()));
    j.on_opentitle(|id| with_job(|j| j.opentitle(&id)));
    j.on_audioedit(|i, t, b, c, d, n, title| with_job(|j| j.audioedit(i, &t, b, c, d, n, &title)));
    j.on_audioadd(|n| with_job(|j| j.audioadd(n)));
    j.on_audioremove(|i| with_job(|j| j.audioremove(i)));
    j.on_subedit(|i, l, t, d, f, o, ocr| with_job(|j| j.subedit(i, &l, &t, d, f, o, ocr)));
    j.on_subadd(|n| with_job(|j| j.subadd(n)));
    j.on_subremove(|i| with_job(|j| j.subremove(i)));
    j.on_submove(|a, b| with_job(|j| j.submove(a, b)));
    j.on_chapmode(|m| with_job(|j| j.chapmode(&m)));
    j.on_chaprename(|i, t| with_job(|j| j.chaprename(i, &t)));
    j.on_chaptime(|i, t| with_job(|j| j.chaptime(i, &t)));
    j.on_chapadd(|p| with_job(|j| j.chapadd(p as f64)));
    j.on_chapremove(|i| with_job(|j| j.chapremove(i)));
    j.on_chapevery(|m| with_job(|j| j.chapevery(m)));
    j.on_chaprenumber(|| with_job(|j| j.chaprenumber()));
    j.on_browse_file(|| {
        dialog(Pick::File("Choose a film", VIDEO), |p| {
            with_job(|j| j.open(&p))
        })
    });
    j.on_browse_folder(|| {
        dialog(
            Pick::Folder(
                "Add every film in a folder to the queue, or open a Blu-ray or DVD folder",
            ),
            |p| with_job(|j| j.batch(&p)),
        )
    });
    j.on_browse_subtitle(|| {
        dialog(Pick::File("Add a subtitle file", SUBS), |p| {
            with_job(|j| j.subfile(&p))
        })
    });
    j.on_import_chapters(|| {
        dialog(Pick::File("Import chapters", CHAPTERS), |p| {
            with_job(|j| j.chapimport(&p))
        })
    });
    j.on_export_chapters(|| {
        dialog(
            Pick::Save(
                "Export chapters (.xml for Matroska XML, .txt for OGM)",
                "chapters.xml",
            ),
            |p| with_job(|j| j.chapexport(&p)),
        )
    });
    j.on_open_link(|url| {
        let _ = std::process::Command::new("xdg-open")
            .arg(url.as_str())
            .spawn();
    });

    let q = ui.global::<Queue>();
    q.on_start(|| with_queue(|q| q.start()));
    q.on_hold(|| with_queue(|q| q.hold()));
    q.on_pause(|id| with_queue(|q| q.pause(id as i64)));
    q.on_resume(|id| with_queue(|q| q.resume(id as i64)));
    q.on_cancel(|id| with_queue(|q| q.cancel(id as i64)));
    q.on_retry(|id| with_queue(|q| q.retry(id as i64)));
    q.on_remove(|id| with_queue(|q| q.remove(id as i64)));
    q.on_up(|id| with_queue(|q| q.up(id as i64)));
    q.on_down(|id| with_queue(|q| q.down(id as i64)));
    q.on_clear(|| with_queue(|q| q.clear()));
    q.on_reveal(|id| with_queue(|q| q.reveal(id as i64)));
    q.on_refresh(|| with_queue(|q| q.refresh()));
    q.on_checks(|id| ss(&read_queue(|q| q.checks(id as i64)).unwrap_or_default()));

    let e = ui.global::<Editor>();
    e.on_start(|id| with_editor(|e| e.start(&id)));
    e.on_discard(|| with_editor(|e| e.discard()));
    e.on_set(|p, v| with_editor(|e| e.set(&p, &v)));
    e.on_ruleadd(|| with_editor(|e| e.ruleadd()));
    e.on_ruleremove(|i| with_editor(|e| e.ruleremove(i)));
    e.on_rulemove(|a, b| with_editor(|e| e.rulemove(a, b)));
    e.on_ruleset(|i, k, v| with_editor(|e| e.ruleset(i, &k, &v)));
    e.on_save(|id| ss(&with_editor(|e| e.save(&id))));
    e.on_optview(|k| with_editor(|e| e.optview(&k)));
    e.on_optset(|f, v| with_editor(|e| e.optset(&f, &v)));
    e.on_optother(|t| with_editor(|e| e.optother(&t)));
    e.on_remove(|id| with_editor(|e| e.remove(&id)));

    // Drops through Slint's DropArea (Qt backend).
    ui.on_accepts(|data| first_path(&data).is_some());
    ui.on_first_path(|data| ss(&first_path(&data).unwrap_or_default()));
}

/// The label shown for `value`; like the Qt combo box, the first option
/// when the value is not among them.
fn option_label(options: impl Iterator<Item = Opt>, value: &str) -> SharedString {
    let mut first = None;
    for o in options {
        if o.value == value {
            return o.label;
        }
        first.get_or_insert(o.label);
    }
    first.unwrap_or_default()
}

fn first_path(data: &slint::DataTransfer) -> Option<String> {
    data.file_paths()
        .ok()?
        .next()
        .map(|p| p.to_string_lossy().into_owned())
}

/// winit backend: drags of files from other apps arrive as winit events,
/// one `DroppedFile` per file (X11 only in winit 0.30). Open the first.
#[cfg(not(feature = "qt"))]
pub fn hook_native_drops(ui: &AppWindow) {
    use slint::winit_030::winit::event::WindowEvent;
    use slint::winit_030::{EventResult, WinitWindowAccessor};
    use std::cell::Cell;
    use std::rc::Rc;
    let weak = ui.as_weak();
    let opened = Rc::new(Cell::new(false));
    ui.window().on_winit_window_event(move |_, event| {
        let Some(ui) = weak.upgrade() else {
            return EventResult::Propagate;
        };
        let app = ui.global::<App>();
        match event {
            WindowEvent::HoveredFile(_) => {
                opened.set(false);
                app.set_native_drag(true);
            }
            WindowEvent::HoveredFileCancelled => app.set_native_drag(false),
            WindowEvent::DroppedFile(path) => {
                let take = app.get_drag_over();
                app.set_native_drag(false);
                if take && !opened.replace(true) {
                    let path = path.to_string_lossy().into_owned();
                    // Let this event finish before the controller runs.
                    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                        with_job(|j| j.open(&path));
                    });
                }
            }
            _ => {}
        }
        EventResult::Propagate
    });
}

#[cfg(feature = "qt")]
pub fn hook_native_drops(_: &AppWindow) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_and_fields() {
        let r = rows("a\tb\t1\nc");
        assert_eq!(r.len(), 2);
        assert_eq!(
            (col(&r[0], 1), flag(&r[0], 2), int(&r[0], 2)),
            ("b", true, 1)
        );
        assert_eq!(
            (col(&r[1], 5), flag(&r[1], 1), int(&r[1], 0)),
            ("", false, 0)
        );
        assert!(rows("").is_empty());
        assert_eq!(
            url_path("file:///tmp/a b.png"),
            PathBuf::from("/tmp/a b.png")
        );
    }

    #[test]
    fn editor_cells() {
        let c = cell(&[
            "video.encoder",
            "Encoder",
            "choice",
            "x265",
            "x265=x265 (CPU)|svt_av1=SVT-AV1",
            "",
        ]);
        let opts: Vec<Opt> = c.options.iter().collect();
        assert_eq!(opts.len(), 2);
        assert_eq!(
            (opts[1].value.as_str(), opts[1].label.as_str()),
            ("svt_av1", "SVT-AV1")
        );

        let toggle = opt_cell(&[
            "--no-sao",
            "SAO off",
            "Loop filters",
            "toggle",
            "",
            "off",
            "",
            "",
            "",
            "Turns SAO off",
        ]);
        let labels: Vec<String> = toggle.choices.iter().map(|o| o.label.to_string()).collect();
        assert_eq!(labels, ["Default (off)", "On", "Off"]);
        let choice = opt_cell(&[
            "--me",
            "Motion search",
            "Analysis",
            "choice",
            "umh",
            "hex",
            "dia|hex|umh",
            "",
            "",
            "",
        ]);
        assert_eq!(choice.choices.iter().count(), 4);
        assert_eq!(choice.value.as_str(), "umh");
    }

    #[test]
    fn select_labels() {
        let opts = vec![
            opt("keep", "Keep the source's chapters"),
            opt("none", "No chapters"),
        ];
        assert_eq!(
            option_label(opts.clone().into_iter(), "none").as_str(),
            "No chapters"
        );
        // Unknown value: the first option, as Qt's combo box showed.
        assert_eq!(
            option_label(opts.into_iter(), "x").as_str(),
            "Keep the source's chapters"
        );
        assert_eq!(option_label(std::iter::empty(), "x").as_str(), "");
    }

    #[test]
    fn controllers_describe_presets() {
        let j = crate::controller::Job::default();
        let toml = j.describe("quality-default");
        assert!(toml.contains("name = \"Quality Default\""), "{toml}");
    }
}
