// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The Anvil contributors (see AUTHORS)
//! The job editor: the open file, its plan and every per-file change.
//!
//! It holds no encoding logic: decisions are delegated to `anvil-core`.
//! Anything that runs an external tool (probing, auto-crop, preview frames,
//! tool detection, batch adding) runs on a background thread with a timeout,
//! and results are posted back to the UI thread, so the window never freezes
//! however large the file.
//!
//! Jobs go to the shared persistent queue (see `queue`).
//!
//! Lists are kept as newline-separated rows with tab-separated fields (the
//! format of the Qt app this was ported from); the UI layer splits them.

// UI callbacks take plain values, so one with eight (audioedit) is clearer
// than a packed string.
#![allow(clippy::too_many_arguments)]

use crate::controller::Poster;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anvil_core::audio::{default_audio_plan, move_track, AudioAction, AudioPlan, AudioTarget};
use anvil_core::chapters::{self, ChapterPlan};
use anvil_core::crop::Crop;
use anvil_core::disc;
use anvil_core::jobfile::JobFile;
use anvil_core::model::channel_layout;
use anvil_core::model::{DynamicRange, SourceInfo};
use anvil_core::paths::normalise_input_path;
use anvil_core::pipeline::{default_output_path, default_work_dir, plan_job, JobPlan, PlanOptions};
use anvil_core::preset::{Origin, Preset, PresetStore, DEFAULT_PRESET};
use anvil_core::probe::{parse_ffprobe_json, probe_file};
use anvil_core::process::run_with_timeout;
use anvil_core::progress::format_duration;
use anvil_core::scriptgen::{self, FieldOrder, FilterProfile, SourceFilter};
use anvil_core::subtitles::{self, SubSource, SubtitlePlan};
use anvil_core::tools::detect_all;
use anvil_core::trackmap::TrackIdMap;

use crate::controller::queue::{data_dir, runner};

/// Large UHD remuxes on spinning disks or network shares can take a while to
/// open; anything beyond this is treated as a hang.
const PROBE_TIMEOUT: Duration = Duration::from_secs(120);
/// Each auto-crop sample decodes a handful of frames.
const CROP_SAMPLE_TIMEOUT: Duration = Duration::from_secs(60);
const CROP_SAMPLES: u32 = 12;
/// Source preview frames are a quick seek.
const SOURCE_FRAME_TIMEOUT: Duration = Duration::from_secs(60);
/// The first after-filters frame of a big file waits for indexing.
const FILTERED_FRAME_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Bumped for every preview request; only the newest result is shown.
static PREVIEW_GENERATION: AtomicU64 = AtomicU64::new(0);
/// Set by Cancel while a disc title is being copied.
static DISC_CANCEL: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
pub struct Job {
    pub status: String,
    pub error: String,
    pub source: String,
    pub summary: String,
    pub badges: String,
    pub audio: String,
    pub warnings: String,
    pub steps: String,
    pub filters: String,
    pub script: String,
    pub presets: String,
    pub preset: String,
    pub crop: String,
    pub tools: String,
    pub busy: bool,
    pub loaded: bool,
    pub scanning: bool,
    pub frame: String,
    pub frameinfo: String,
    pub framebusy: bool,
    pub framesource: bool,
    pub srcw: i32,
    pub srch: i32,
    pub cropl: i32,
    pub cropr: i32,
    pub cropt: i32,
    pub cropb: i32,
    pub duration: f64,
    pub hdr: bool,
    pub origin: String,
    pub copying: bool,
    pub audiosources: String,
    pub subs: String,
    pub subsources: String,
    pub chapters: String,
    pub chaptermode: String,
    pub chaptersummary: String,
    pub titles: String,
    pub chain: String,
    pub catalogue: String,
    pub plugins: String,
    pub vsversion: String,
    pub scriptmode: String,
    pub generated: String,
    pub filtersource: String,
    pub rules: String,
    pub hardware: String,
    pub estimate: String,
    pub estimating: bool,
    pub estimate_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,

    // Private state, not shown in the UI.
    pub info: Option<SourceInfo>,
    pub crop_value: Option<Crop>,
    pub audio_plan: Option<Vec<AudioPlan>>,
    pub sub_plan: Option<Vec<SubtitlePlan>>,
    pub chapter_plan: Option<ChapterPlan>,
    pub filter_plan: Option<FilterProfile>,
    /// VapourSynth plugins found by the last scan.
    pub inventory: Option<Result<scriptgen::Inventory, String>>,
    pub preset_id: String,
    pub plan: Option<JobPlan>,
    /// mkvmerge track IDs for non-MKV sources (M2TS).
    pub track_ids: Option<TrackIdMap>,
    /// Tool versions from the last scan, recorded in job files.
    pub tool_versions: BTreeMap<String, String>,
    /// Origin text and title rows for the next source adopted (set by the
    /// disc flow).
    pub pending_origin: Option<String>,
    pub pending_titles: Option<String>,
    /// The disc the current source came from.
    pub disc_path: Option<String>,
    pub pending_disc: Option<String>,
}

fn home() -> Option<String> {
    std::env::var("HOME").ok()
}

/// Built-in presets plus the user's own from ~/.config/anvil/presets.
/// The preset for a source, with its rules applied (plain resolve when no
/// source is open).
fn resolve_for(id: &str, info: Option<&SourceInfo>) -> anvil_core::Result<(Preset, Vec<String>)> {
    let s = store()?;
    match info {
        Some(i) => s.resolve_for(id, i, None).map(|r| (r.preset, r.applied)),
        None => s.resolve(id, None).map(|p| (p, Vec::new())),
    }
}

pub(crate) fn user_preset_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home().map(|h| PathBuf::from(h).join(".config")))
        .map(|b| b.join("anvil").join("presets"))
}

pub(crate) fn store() -> anvil_core::Result<PresetStore> {
    let mut s = PresetStore::builtin()?;
    if let Some(dir) = user_preset_dir() {
        s.load_user_dir(&dir)?;
    }
    Ok(s)
}

fn q(s: &str) -> String {
    String::from(s)
}

/// Keep rows parseable: tabs and newlines inside a field would split it.
fn field(s: &str) -> String {
    s.replace(['\t', '\n'], " ")
}

pub fn preview_dir() -> PathBuf {
    std::env::temp_dir().join(format!("anvil-preview-{}", std::process::id()))
}

/// Plan a source with a preset; shared by the editor and batch adding so
/// both make identical jobs.
fn plan_for(
    info: &SourceInfo,
    preset: &Preset,
    crop: Option<Crop>,
    edits: Edits,
    track_ids: Option<TrackIdMap>,
) -> anvil_core::Result<JobPlan> {
    let src = Path::new(&info.path);
    let out_dir = src.parent().unwrap_or(Path::new("."));
    plan_job(
        info,
        preset,
        &PlanOptions {
            work_dir: default_work_dir(src, out_dir),
            output: default_output_path(src, out_dir),
            crop,
            audio_override: edits.audio,
            subtitle_override: edits.subs,
            chapters: edits.chapters,
            filters: edits.filters,
            track_ids,
        },
    )
}

/// Output audio rows for the UI: "description<TAB>target<TAB>bitrate<TAB>
/// channels<TAB>delay<TAB>normalise<TAB>source<TAB>title<TAB>max channels<TAB>
/// DTS core possible<TAB>default".
fn audio_rows(plan: &JobPlan, info: &SourceInfo) -> String {
    plan.audio
        .iter()
        .map(|a| {
            let src = info.audio.iter().find(|t| t.index == a.source_index);
            let (target, bitrate, channels) = match &a.action {
                AudioAction::Passthrough => ("copy", 0, src.map_or(2, |t| t.channels)),
                AudioAction::Encode {
                    target,
                    bitrate_kbps,
                    channels,
                } => (target.id(), *bitrate_kbps, *channels),
            };
            let source = src.map_or_else(String::new, |t| {
                format!(
                    "{} {} {}",
                    t.codec.display_name(),
                    channel_layout(t.channels),
                    t.language.as_deref().unwrap_or("und")
                )
            });
            let dts_core = src.is_some_and(|t| {
                matches!(
                    t.codec,
                    anvil_core::model::AudioCodec::DtsHdMa
                        | anvil_core::model::AudioCodec::DtsHdHra
                )
            });
            [
                field(&a.describe()),
                target.into(),
                bitrate.to_string(),
                channels.to_string(),
                a.delay_ms.to_string(),
                u8::from(a.loudness_lufs.is_some()).to_string(),
                field(&source),
                field(a.title.as_deref().unwrap_or("")),
                src.map_or(2, |t| t.channels).to_string(),
                u8::from(dts_core).to_string(),
                u8::from(a.default).to_string(),
            ]
            .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn audio_sources(info: &SourceInfo) -> String {
    info.audio
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.embedded_core)
        .map(|(i, t)| {
            format!(
                "{}\t{}. {} {} {}{}",
                i + 1,
                i + 1,
                t.codec.display_name(),
                channel_layout(t.channels),
                t.language.as_deref().unwrap_or("und"),
                t.title
                    .as_deref()
                    .map(|s| format!(" \"{}\"", field(s)))
                    .unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn sub_rows(plan: &JobPlan) -> String {
    plan.subtitles
        .iter()
        .map(|s| {
            let can_forced_only = s.codec == anvil_core::model::SubtitleCodec::Pgs
                && matches!(s.source, SubSource::Track { .. });
            [
                field(&s.describe()),
                field(s.language.as_deref().unwrap_or("")),
                field(s.title.as_deref().unwrap_or("")),
                u8::from(s.default).to_string(),
                u8::from(s.forced).to_string(),
                u8::from(s.forced_only).to_string(),
                u8::from(can_forced_only).to_string(),
                u8::from(subtitles::can_ocr(s)).to_string(),
                u8::from(s.ocr).to_string(),
                if matches!(s.source, SubSource::File { .. }) {
                    "file"
                } else {
                    "track"
                }
                .into(),
            ]
            .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn sub_sources(info: &SourceInfo) -> String {
    info.subtitles
        .iter()
        .enumerate()
        .map(|(i, t)| {
            format!(
                "{}\t{}. {} {}{}{}",
                i + 1,
                i + 1,
                subtitles::codec_name(t.codec),
                t.language.as_deref().unwrap_or("und"),
                t.title
                    .as_deref()
                    .map(|s| format!(" \"{}\"", field(s)))
                    .unwrap_or_default(),
                if t.forced { " (forced)" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Chapter rows ("time<TAB>title"), the mode and a one-line summary.
fn chapter_rows(plan: &JobPlan, info: &SourceInfo) -> (String, &'static str, String) {
    let (list, mode) = match &plan.chapters {
        ChapterPlan::Keep => (info.chapters.clone(), "keep"),
        ChapterPlan::Drop => (Vec::new(), "none"),
        ChapterPlan::Custom { chapters } => (chapters.clone(), "custom"),
    };
    let rows = list
        .iter()
        .map(|c| {
            format!(
                "{}\t{}",
                chapters::format_time(c.start_secs),
                field(&c.title)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    (rows, mode, plan.chapters.describe(info.chapters.len()))
}

fn chain_rows(p: &FilterProfile) -> String {
    p.blocks
        .iter()
        .map(|b| format!("{}\t{}\t{}", b.id(), field(&b.label()), field(&b.setting())))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What the chain needs and whether it is installed (1, 0, or ? before a scan).
fn plugin_rows(p: &FilterProfile, inv: Option<&Result<scriptgen::Inventory, String>>) -> String {
    if p.blocks.is_empty() && p.script.is_none() {
        // Crop-only jobs decode with FFmpeg: nothing to install.
        return String::new();
    }
    p.requirements()
        .iter()
        .map(|r| {
            let have = match inv {
                Some(Ok(i)) => u8::from(i.has(r)).to_string(),
                _ => "?".into(),
            };
            format!("{}\t{have}\t{}", r.name(), field(r.install_hint()))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The user's per-file changes; `None` keeps the preset's choice.
#[derive(Default)]
struct Edits {
    audio: Option<Vec<AudioPlan>>,
    subs: Option<Vec<SubtitlePlan>>,
    chapters: Option<ChapterPlan>,
    filters: Option<FilterProfile>,
}

/// Make a queue thumbnail in the background and attach it to the job.
fn thumbnail_later(id: i64, info: SourceInfo) {
    std::thread::spawn(move || {
        let dir = data_dir().join("thumbs");
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let out = dir.join(format!("{id}.jpg")).to_string_lossy().into_owned();
        let cmd = anvil_core::preview::thumbnail_command(&info, &out);
        if run_with_timeout(&cmd.program, &cmd.args, SOURCE_FRAME_TIMEOUT).is_ok_and(|o| o.success)
        {
            if let Some(r) = runner() {
                let _ = r.set_thumbnail(id, &out);
            }
        }
    });
}

/// Where a disc title's MKV copy goes: beside the disc folder when that is
/// writable, else ~/Videos/Anvil (discs mounted read-only).
fn copy_dir(d: &disc::Disc) -> PathBuf {
    let beside = d.root.parent().map(Path::to_path_buf);
    if let Some(dir) = beside {
        let probe = dir.join(format!(".anvil-write-test-{}", std::process::id()));
        if std::fs::write(&probe, b"").is_ok() {
            let _ = std::fs::remove_file(&probe);
            return dir;
        }
    }
    let fallback = PathBuf::from(home().unwrap_or_else(|| ".".into()))
        .join("Videos")
        .join("Anvil");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

/// Video files in a folder (two levels deep), skipping disc structures and
/// Anvil's own work folders.
fn media_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.starts_with('.') || name == "BDMV" || name == "VIDEO_TS" {
            continue;
        }
        if p.is_dir() {
            if depth > 0 {
                media_files(&p, depth - 1, out);
            }
        } else if let Some(ext) = p.extension().map(|e| e.to_ascii_lowercase()) {
            let is_output = name.contains(".anvil.");
            if !is_output && ["mkv", "m2ts", "mp4", "ts"].iter().any(|e| ext == *e) {
                out.push(p);
            }
        }
    }
}

impl Job {
    pub fn initialize(&mut self) {
        self.publish_presets();
        self.preset = q(DEFAULT_PRESET);
        self.preset_id = DEFAULT_PRESET.to_string();
        self.status = q("Drop a film or a folder, or browse, to start");
        self.scan();
    }
}

impl Job {
    pub fn open(&mut self, path: &str) {
        let path = normalise_input_path(path, home().as_deref());
        if path.is_empty() || self.busy {
            return;
        }
        let p = Path::new(&path);
        if !p.exists() {
            self.error = q(&format!("File not found: {path}"));
            return;
        }
        if disc::detect(p).is_some() {
            return self.open_disc(path, None);
        }
        if p.is_dir() {
            return self.batch(&q(&path));
        }
        self.error = String::new();
        self.busy = true;
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.status = q(&format!(
            "Reading {name}… large UHD files can take a moment"
        ));

        let thread = Poster;
        std::thread::spawn(move || {
            // For M2TS and other non-MKV sources, also map track IDs now so
            // the mux step references the right tracks.
            let result = probe_file(&path, PROBE_TIMEOUT).map(|info| {
                let ids = anvil_core::trackmap::identify(&info, PROBE_TIMEOUT)
                    .ok()
                    .flatten();
                (info, ids)
            });
            let _ = thread.queue(move |qobj: &mut Job| {
                qobj.busy = false;
                match result {
                    Ok((info, ids)) => {
                        qobj.track_ids = ids;
                        qobj.adopt(info, &path)
                    }
                    Err(e) => {
                        qobj.error = q(&format!("Could not read {path}: {e}"));
                        qobj.status = q("Drop a film or a folder, or browse, to start");
                    }
                }
            });
        });
    }

    /// Open a Blu-ray or DVD folder: copy its main title to MKV (no
    /// re-encoding, progress in the status line), then open that file.
    fn open_disc(&mut self, path: String, choice: Option<String>) {
        self.error = String::new();
        self.busy = true;
        self.copying = true;
        self.status = q("Reading the disc's titles…");
        DISC_CANCEL.store(false, Ordering::SeqCst);
        let thread = Poster;
        std::thread::spawn(move || {
            let progress_thread = thread;
            let result = (|| -> Result<(PathBuf, String, String), String> {
                let d = disc::scan(Path::new(&path), PROBE_TIMEOUT).map_err(|e| e.to_string())?;
                let best = disc::main_title(&d)
                    .ok_or("the disc has no titles")?
                    .clone();
                let main = match &choice {
                    Some(id) => d
                        .titles
                        .iter()
                        .find(|t| &t.id == id)
                        .cloned()
                        .ok_or_else(|| format!("the disc has no title {id}"))?,
                    None => best.clone(),
                };
                let rows = d
                    .titles
                    .iter()
                    .map(|t| {
                        format!(
                            "{}\t{}\t{}\t{}",
                            field(&t.id),
                            field(&t.describe(d.kind)),
                            u8::from(t.id == best.id),
                            u8::from(t.id == main.id)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let what = main.describe(d.kind);
                let target = disc::remux_path(&d, &main, &copy_dir(&d));
                let mut origin = format!(
                    "From the {} {}: {what}{}{}. Copied to {} without re-encoding.",
                    d.kind.name(),
                    d.label,
                    if main.id == best.id && d.titles.len() > 1 {
                        " (the main title)"
                    } else {
                        ""
                    },
                    if d.titles.len() > 1 {
                        format!(", one of {} titles", d.titles.len())
                    } else {
                        String::new()
                    },
                    target.display()
                );
                for n in main.notes(d.kind) {
                    origin.push(' ');
                    origin.push_str(&n);
                }
                let mut last = -1i64;
                let (kind, label) = (d.kind.name(), d.label.clone());
                disc::copy_title(&main, &target, &DISC_CANCEL, |p| {
                    let pct = (p * 100.0).round() as i64;
                    if pct != last {
                        last = pct;
                        let note = format!(
                            "Copying the {kind} {label} main title ({what}) to MKV: {pct}%"
                        );
                        let _ = progress_thread.queue(move |qobj: &mut Job| qobj.status = q(&note));
                    }
                })
                .map_err(|e| e.to_string())?;
                Ok((target, origin, rows))
            })();
            let _ = thread.queue(move |qobj: &mut Job| {
                qobj.copying = false;
                qobj.busy = false;
                match result {
                    Ok((target, origin, rows)) => {
                        let r = &mut *qobj;
                        r.pending_origin = Some(origin);
                        r.pending_titles = Some(rows);
                        r.pending_disc = Some(path.clone());
                        qobj.open(&q(&target.to_string_lossy()));
                    }
                    Err(e) => {
                        if DISC_CANCEL.load(Ordering::SeqCst) {
                            qobj.status = q("Disc copy cancelled");
                        } else {
                            qobj.error = q(&format!("Could not open the disc: {e}"));
                            qobj.status = q("Drop a film or a folder, or browse, to start");
                        }
                    }
                }
            });
        });
    }

    pub fn stop(&mut self) {
        DISC_CANCEL.store(true, Ordering::SeqCst);
    }

    // ---- Filter chain -------------------------------------------------------

    fn current_filters(&self) -> Option<(FilterProfile, SourceInfo)> {
        let r = self;
        Some((r.plan.as_ref()?.profile.clone(), r.info.clone()?))
    }

    fn use_filters(&mut self, result: Result<FilterProfile, String>) {
        self.apply(
            result.map_err(|reason| anvil_core::Error::Invalid {
                field: "filters",
                reason,
            }),
            |r, p| r.filter_plan = Some(p),
        );
    }

    pub fn filteradd(&mut self, id: &str) {
        let Some((mut p, info)) = self.current_filters() else {
            return;
        };
        let order = if info.video.top_field_first {
            FieldOrder::TopFieldFirst
        } else {
            FieldOrder::BottomFieldFirst
        };
        let result = match scriptgen::new_block(id, order) {
            Some(b) => {
                // Field filters go first; everything else at the end.
                if b.runs_before_crop() {
                    p.blocks.insert(0, b);
                } else {
                    p.blocks.push(b);
                }
                Ok(p)
            }
            None => Err(format!("no filter called {id}")),
        };
        self.use_filters(result);
    }

    pub fn filterremove(&mut self, index: i32) {
        let Some((mut p, _)) = self.current_filters() else {
            return;
        };
        if (index.max(0) as usize) < p.blocks.len() {
            p.blocks.remove(index.max(0) as usize);
            self.use_filters(Ok(p));
        }
    }

    pub fn filtermove(&mut self, from: i32, to: i32) {
        let Some((mut p, _)) = self.current_filters() else {
            return;
        };
        let (from, to) = (from.max(0) as usize, to.max(0) as usize);
        if from < p.blocks.len() && to < p.blocks.len() {
            let b = p.blocks.remove(from);
            p.blocks.insert(to, b);
            self.use_filters(Ok(p));
        }
    }

    pub fn filterset(&mut self, index: i32, key: &str, value: &str) {
        let Some((mut p, _)) = self.current_filters() else {
            return;
        };
        let result = match p.blocks.get_mut(index.max(0) as usize) {
            Some(b) => b.set(key, value).map(|_| p),
            None => return,
        };
        self.use_filters(result);
    }

    pub fn setsource(&mut self, id: &str) {
        let Some((mut p, _)) = self.current_filters() else {
            return;
        };
        p.source = if id == "lsmash" {
            SourceFilter::LSmash
        } else {
            SourceFilter::BestSource
        };
        self.use_filters(Ok(p));
    }

    pub fn scriptuse(&mut self, text: &str) {
        let Some((mut p, _)) = self.current_filters() else {
            return;
        };
        let text = text.to_string();
        let result = if text.contains("set_output") {
            p.script = Some(text);
            Ok(p)
        } else {
            Err(
                "the script must end with clip.set_output() so the encoder gets a picture"
                    .to_string(),
            )
        };
        self.use_filters(result);
    }

    pub fn scriptreset(&mut self) {
        let Some((mut p, _)) = self.current_filters() else {
            return;
        };
        p.script = None;
        self.use_filters(Ok(p));
    }

    pub fn estimatetime(&mut self) {
        if self.estimating {
            return;
        }
        let Some(probe) = self.plan.as_ref().and_then(|p| p.speed_probe.clone()) else {
            self.estimate =
                q("No estimate: the video is copied, or its length or frame rate is unknown.");
            return;
        };
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.estimate_cancel = Some(cancel.clone());
        self.estimating = true;
        self.estimate = q("Timing short test encodes on this machine...");
        let thread = Poster;
        std::thread::spawn(move || {
            let progress_thread = thread;
            let result = anvil_core::estimate::run(&probe, &cancel, |d, n| {
                let _ = progress_thread.queue(move |qobj: &mut Job| {
                    qobj.estimate = q(&format!(
                        "Timing short test encodes on this machine ({d} of {n})..."
                    ));
                });
            });
            let _ = thread.queue(move |qobj: &mut Job| {
                qobj.estimating = false;
                qobj.estimate_cancel = None;
                let text = match result {
                    Ok(Some(e)) => e.describe(),
                    Ok(None) => String::new(),
                    Err(e) => format!("Could not estimate: {e}"),
                };
                qobj.estimate = q(&text);
            });
        });
    }

    pub fn estimatestop(&mut self) {
        if let Some(c) = self.estimate_cancel.take() {
            c.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub fn pluginscan(&mut self) {
        let thread = Poster;
        std::thread::spawn(move || {
            let inv = scriptgen::inventory(Duration::from_secs(30));
            let _ = thread.queue(move |qobj: &mut Job| {
                let text = match &inv {
                    Ok(i) => format!("VapourSynth {} · {} plugins", i.version, i.plugins.len()),
                    Err(e) => e.clone(),
                };
                qobj.vsversion = q(&text);
                qobj.inventory = Some(inv);
                let rows = qobj
                    .plan
                    .as_ref()
                    .map(|p| plugin_rows(&p.profile, qobj.inventory.as_ref()))
                    .unwrap_or_default();
                qobj.plugins = q(&rows);
            });
        });
    }

    pub fn opentitle(&mut self, id: &str) {
        if self.busy {
            return;
        }
        if let Some(path) = self.disc_path.clone() {
            self.open_disc(path, Some(id.to_string()));
        }
    }

    // ---- Track and chapter editing -----------------------------------------
    // Each edit starts from what the current plan holds, changes it, keeps
    // it as the job's override and re-plans. Problems show in the banner.

    fn current_audio(&self) -> Option<(Vec<AudioPlan>, SourceInfo)> {
        let r = self;
        Some((r.plan.as_ref()?.audio.clone(), r.info.clone()?))
    }

    fn current_subs(&self) -> Option<(Vec<SubtitlePlan>, SourceInfo)> {
        let r = self;
        Some((r.plan.as_ref()?.subtitles.clone(), r.info.clone()?))
    }

    /// The chapter list to edit: the custom list, or the source's (or one
    /// every 5 minutes) when switching to custom.
    fn current_chapters(&self) -> Option<(Vec<chapters::Chapter>, SourceInfo)> {
        let r = self;
        let info = r.info.clone()?;
        let list = match &r.plan.as_ref()?.chapters {
            ChapterPlan::Custom { chapters } => chapters.clone(),
            _ if !info.chapters.is_empty() => info.chapters.clone(),
            _ => chapters::every(5.0, info.duration_secs.unwrap_or(0.0)).unwrap_or_default(),
        };
        Some((list, info))
    }

    fn apply<T>(&mut self, result: anvil_core::Result<T>, set: impl FnOnce(&mut Job, T)) {
        match result {
            Ok(v) => {
                set(self, v);
                self.error = String::new();
                self.replan();
            }
            Err(e) => self.error = q(&e.to_string()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn audioedit(
        &mut self,
        index: i32,
        target: &str,
        bitrate: i32,
        channels: i32,
        delay: i32,
        normalise: bool,
        title: &str,
    ) {
        let Some((mut plan, info)) = self.current_audio() else {
            return;
        };
        let i = index.max(0) as usize;
        let target = target.to_string();
        let result = (|| {
            let src_index =
                plan.get(i)
                    .map(|p| p.source_index)
                    .ok_or(anvil_core::Error::Invalid {
                        field: "audio track",
                        reason: format!("no output track {}", i + 1),
                    })?;
            let source = info
                .audio
                .iter()
                .find(|t| t.index == src_index)
                .cloned()
                .ok_or(anvil_core::Error::Invalid {
                    field: "audio track",
                    reason: "its source track is missing".into(),
                })?;
            let edit = anvil_core::audio::TrackEdit {
                target: if target == "copy" {
                    None
                } else {
                    AudioTarget::from_id(&target)
                },
                bitrate_kbps: bitrate.max(0) as u32,
                channels: channels.max(1) as u32,
                delay_ms: delay,
                normalise,
                title: Some(title.to_string()),
            };
            anvil_core::audio::edit_track(&mut plan, i, &source, &edit)?;
            Ok(plan)
        })();
        self.apply(result, |r, p| r.audio_plan = Some(p));
    }

    pub fn audioadd(&mut self, number: i32) {
        let Some((mut plan, info)) = self.current_audio() else {
            return;
        };
        let result = info
            .audio
            .get((number - 1).max(0) as usize)
            .map(|t| {
                anvil_core::audio::add_track(&mut plan, t);
                plan
            })
            .ok_or(anvil_core::Error::Invalid {
                field: "audio track",
                reason: format!("the source has no audio track {number}"),
            });
        self.apply(result, |r, p| r.audio_plan = Some(p));
    }

    pub fn audioremove(&mut self, index: i32) {
        let Some((mut plan, _)) = self.current_audio() else {
            return;
        };
        let result =
            anvil_core::audio::remove_track(&mut plan, index.max(0) as usize).map(|_| plan);
        self.apply(result, |r, p| r.audio_plan = Some(p));
    }

    pub fn subedit(
        &mut self,
        index: i32,
        language: &str,
        title: &str,
        isdefault: bool,
        forced: bool,
        forcedonly: bool,
        ocr: bool,
    ) {
        let Some((mut plan, _)) = self.current_subs() else {
            return;
        };
        let lang = language.to_string();
        let edit = subtitles::SubEdit {
            language: (!lang.trim().is_empty()).then_some(lang),
            title: Some(title.to_string()),
            default: isdefault,
            forced,
            forced_only: forcedonly,
            ocr,
        };
        let result =
            subtitles::edit_subtitle(&mut plan, index.max(0) as usize, &edit).map(|_| plan);
        self.apply(result, |r, p| r.sub_plan = Some(p));
    }

    pub fn subadd(&mut self, number: i32) {
        let Some((mut plan, info)) = self.current_subs() else {
            return;
        };
        let result = subtitles::add_source_subtitle(
            &mut plan,
            &info.subtitles,
            (number - 1).max(0) as usize,
        )
        .map(|_| plan);
        self.apply(result, |r, p| r.sub_plan = Some(p));
    }

    pub fn subfile(&mut self, path: &str) {
        let Some((mut plan, _)) = self.current_subs() else {
            return;
        };
        let path = normalise_input_path(path, home().as_deref());
        let result = subtitles::add_file(&mut plan, Path::new(&path)).map(|_| plan);
        self.apply(result, |r, p| r.sub_plan = Some(p));
    }

    pub fn subremove(&mut self, index: i32) {
        let Some((mut plan, _)) = self.current_subs() else {
            return;
        };
        let result = subtitles::remove_subtitle(&mut plan, index.max(0) as usize).map(|_| plan);
        self.apply(result, |r, p| r.sub_plan = Some(p));
    }

    pub fn submove(&mut self, from: i32, to: i32) {
        let Some((mut plan, _)) = self.current_subs() else {
            return;
        };
        let result = subtitles::move_subtitle(&mut plan, from.max(0) as usize, to.max(0) as usize)
            .map(|_| plan);
        self.apply(result, |r, p| r.sub_plan = Some(p));
    }

    fn use_chapters(&mut self, result: anvil_core::Result<Vec<chapters::Chapter>>) {
        self.apply(result, |r, list| {
            r.chapter_plan = Some(ChapterPlan::Custom { chapters: list })
        });
    }

    pub fn chapmode(&mut self, mode: &str) {
        match mode.to_string().as_str() {
            "keep" => self.apply(Ok(()), |r, _| r.chapter_plan = Some(ChapterPlan::Keep)),
            "none" => self.apply(Ok(()), |r, _| r.chapter_plan = Some(ChapterPlan::Drop)),
            _ => {
                let Some((list, _)) = self.current_chapters() else {
                    return;
                };
                self.use_chapters(Ok(list));
            }
        }
    }

    pub fn chaprename(&mut self, index: i32, title: &str) {
        let Some((mut list, _)) = self.current_chapters() else {
            return;
        };
        let title = title.to_string();
        let result = match list.get_mut(index.max(0) as usize) {
            Some(c) if !title.trim().is_empty() => {
                c.title = title.trim().to_string();
                Ok(list)
            }
            Some(_) => Err(anvil_core::Error::Invalid {
                field: "chapter title",
                reason: "a chapter needs a title".into(),
            }),
            None => return,
        };
        self.use_chapters(result);
    }

    pub fn chaptime(&mut self, index: i32, time: &str) {
        let Some((mut list, info)) = self.current_chapters() else {
            return;
        };
        let i = index.max(0) as usize;
        if i >= list.len() {
            return;
        }
        let text = time.to_string();
        let result = match chapters::parse_time(&text) {
            None => Err(anvil_core::Error::Invalid {
                field: "chapter time",
                reason: format!("'{text}' is not a time such as 1:02:03.5"),
            }),
            Some(t) => {
                let old = list.remove(i);
                chapters::add(&mut list, t, Some(old.title), info.duration_secs).map(|_| list)
            }
        };
        self.use_chapters(result);
    }

    pub fn chapadd(&mut self, position: f64) {
        let Some((mut list, info)) = self.current_chapters() else {
            return;
        };
        let t = anvil_core::preview::time_at(&info, position);
        let result = chapters::add(&mut list, t.floor(), None, info.duration_secs).map(|_| list);
        self.use_chapters(result);
    }

    pub fn chapremove(&mut self, index: i32) {
        let Some((mut list, _)) = self.current_chapters() else {
            return;
        };
        if (index.max(0) as usize) < list.len() {
            list.remove(index.max(0) as usize);
            self.use_chapters(Ok(list));
        }
    }

    pub fn chapevery(&mut self, minutes: i32) {
        let Some((_, info)) = self.current_chapters() else {
            return;
        };
        self.use_chapters(chapters::every(
            f64::from(minutes),
            info.duration_secs.unwrap_or(0.0),
        ));
    }

    pub fn chaprenumber(&mut self) {
        let Some((mut list, _)) = self.current_chapters() else {
            return;
        };
        chapters::renumber(&mut list);
        self.use_chapters(Ok(list));
    }

    pub fn chapimport(&mut self, path: &str) {
        let Some((_, info)) = self.current_chapters() else {
            return;
        };
        let path = normalise_input_path(path, home().as_deref());
        let result = std::fs::read_to_string(&path)
            .map_err(|e| anvil_core::Error::Io {
                path: path.clone().into(),
                source: e,
            })
            .and_then(|t| chapters::parse(&t))
            .map(|mut list| {
                chapters::tidy(&mut list, info.duration_secs);
                list
            });
        self.use_chapters(result);
    }

    pub fn chapexport(&mut self, path: &str) {
        let Some((list, _)) = self.current_chapters() else {
            return;
        };
        let path = normalise_input_path(path, home().as_deref());
        let text = if path.to_ascii_lowercase().ends_with(".xml") {
            chapters::to_matroska_xml(&list, "eng")
        } else {
            chapters::to_ogm(&list)
        };
        match std::fs::write(&path, text) {
            Ok(()) => self.status = q(&format!("Saved {} chapters to {path}", list.len())),
            Err(e) => self.error = q(&format!("Could not save {path}: {e}")),
        }
    }

    pub fn load(&mut self, json_path: &str) {
        let path = normalise_input_path(json_path, home().as_deref());
        let result = std::fs::read_to_string(&path)
            .map_err(|e| e.to_string())
            .and_then(|j| parse_ffprobe_json(&j).map_err(|e| e.to_string()));
        match result {
            Ok(info) => {
                let shown = if info.path.is_empty() {
                    path.clone()
                } else {
                    info.path.clone()
                };
                self.track_ids = None;
                self.adopt(info, &shown);
            }
            Err(e) => self.error = q(&format!("Could not load probe JSON: {e}")),
        }
    }

    /// Take a freshly probed source as the current job, then auto-crop it
    /// (when the preset asks) and show a first preview frame.
    fn adopt(&mut self, info: SourceInfo, shown_path: &str) {
        let real_file = Path::new(&info.path).exists();
        {
            let v = &info.video;
            self.srcw = v.width as i32;
            self.srch = v.height as i32;
            self.duration = info.duration_secs.unwrap_or(0.0);
            self.hdr = v.dynamic_range != DynamicRange::Sdr;
        }
        {
            let r = &mut *self;
            r.info = Some(info);
            r.crop_value = None;
            r.audio_plan = None;
            r.sub_plan = None;
            r.chapter_plan = None;
            r.filter_plan = None;
        }
        self.frame = String::new();
        self.frameinfo = String::new();
        self.error = String::new();
        self.source = q(shown_path);
        let (origin, titles, disc) = {
            let r = &mut *self;
            (
                r.pending_origin.take(),
                r.pending_titles.take(),
                r.pending_disc.take(),
            )
        };
        self.origin = q(&origin.unwrap_or_default());
        self.titles = q(&titles.unwrap_or_default());
        self.disc_path = disc;
        self.loaded = true;
        self.replan();

        if real_file {
            self.preview(0.3, false);
            let auto = resolve_for(&self.preset_id, self.info.as_ref())
                .map(|p| p.0.output.auto_crop)
                .unwrap_or(true);
            if auto {
                self.autocrop();
            }
        }
    }

    pub fn batch(&mut self, folder: &str) {
        let dir = PathBuf::from(normalise_input_path(folder, home().as_deref()));
        if self.busy {
            return;
        }
        // A disc folder is one film, not a folder of films.
        if disc::detect(&dir).is_some() {
            return self.open_disc(dir.to_string_lossy().into_owned(), None);
        }
        let mut files = Vec::new();
        media_files(&dir, 2, &mut files);
        if files.is_empty() {
            self.error = q(&format!(
                "No MKV, M2TS or MP4 files found in {}",
                dir.display()
            ));
            return;
        }
        let Some(queue) = runner() else {
            self.error = q("The queue is not ready yet.");
            return;
        };
        let preset_id = self.preset_id.clone();
        // Check the preset loads; each file then gets its own rules.
        match store().and_then(|s| s.resolve(&preset_id, None)) {
            Ok(_) => {}
            Err(e) => {
                self.error = q(&e.to_string());
                return;
            }
        };
        let tools = self.tool_versions.clone();
        self.error = String::new();
        self.busy = true;
        let total = files.len();
        self.status = q(&format!("Adding {total} files from {}…", dir.display()));

        let thread = Poster;
        let queue = queue.clone();
        std::thread::spawn(move || {
            let mut added = 0;
            let mut problems: Vec<String> = Vec::new();
            for (i, file) in files.iter().enumerate() {
                let name = file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let note = format!(
                    "Adding {} of {total}: {name} (reading and detecting black bars)…",
                    i + 1
                );
                let _ = thread.queue(move |qobj: &mut Job| qobj.status = q(&note));
                let result = probe_file(&file.to_string_lossy(), PROBE_TIMEOUT).and_then(|info| {
                    let preset = resolve_for(&preset_id, Some(&info))?.0;
                    let ids = anvil_core::trackmap::identify(&info, PROBE_TIMEOUT)
                        .ok()
                        .flatten();
                    let crop = if preset.output.auto_crop {
                        let (c, n) = anvil_core::crop::detect(
                            &info,
                            CROP_SAMPLES,
                            CROP_SAMPLE_TIMEOUT,
                            |_, _| {},
                        );
                        (n > 0).then_some(c)
                    } else {
                        None
                    };
                    let plan = plan_for(&info, &preset, crop, Edits::default(), ids)?;
                    let job = JobFile::new(&preset_id, preset.clone(), plan, tools.clone());
                    let id = queue.add(&job)?;
                    thumbnail_later(id, info);
                    Ok(())
                });
                match result {
                    Ok(()) => added += 1,
                    Err(e) => problems.push(format!("{name}: {e}")),
                }
            }
            let _ = thread.queue(move |qobj: &mut Job| {
                qobj.busy = false;
                qobj.status = q(&format!(
                    "Added {added} of {total} files to the queue{}",
                    if added > 0 {
                        ". Open the Queue to start them."
                    } else {
                        ""
                    }
                ));
                if !problems.is_empty() {
                    qobj.error = q(&format!(
                        "Some files could not be added: {}",
                        problems.join("; ")
                    ));
                }
            });
        });
    }

    fn publish_presets(&mut self) {
        match store() {
            Ok(s) => {
                let list = s
                    .ids()
                    .map(|(id, origin)| {
                        let (name, desc, unavailable) = s
                            .resolve(id, None)
                            .map(|p| {
                                let why = anvil_core::settings::encoder_available(p.video.encoder)
                                    .err()
                                    .unwrap_or_default();
                                (p.name, p.description, why)
                            })
                            .unwrap_or_else(|_| (id.to_string(), String::new(), String::new()));
                        let origin = if origin == Origin::User {
                            "user"
                        } else {
                            "built-in"
                        };
                        // Fifth field: why this machine cannot use the
                        // preset (empty when it can).
                        format!(
                            "{id}\t{}\t{}\t{origin}\t{}",
                            field(&name),
                            field(&desc),
                            field(&unavailable)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                self.presets = q(&list);
            }
            Err(e) => self.error = q(&format!("Could not load presets: {e}")),
        }
    }

    pub fn reloadpresets(&mut self, id: &str) {
        self.publish_presets();
        let id = id.to_string();
        let exists = store().is_ok_and(|s| s.ids().any(|(i, _)| i == id));
        let current = self.preset_id.clone();
        let still = store().is_ok_and(|s| s.ids().any(|(i, _)| i == current));
        if exists {
            self.choose(&q(&id));
        } else if !still {
            self.choose(&q(DEFAULT_PRESET));
        } else {
            self.replan();
        }
    }

    pub fn choose(&mut self, id: &str) {
        let id = id.to_string();
        self.preset = q(&id);
        self.preset_id = id;
        self.replan();
    }

    pub fn autocrop(&mut self) {
        if self.busy {
            return;
        }
        let Some(info) = self.info.clone() else {
            return;
        };
        if !Path::new(&info.path).exists() {
            self.error =
                q("Auto-crop needs the original file; this job was loaded from a saved probe.");
            return;
        }
        self.busy = true;
        self.status = q("Detecting black bars…");
        let thread = Poster;
        std::thread::spawn(move || {
            let progress_thread = thread;
            let (crop, sampled) = anvil_core::crop::detect(
                &info,
                CROP_SAMPLES,
                CROP_SAMPLE_TIMEOUT,
                move |done, total| {
                    let _ = progress_thread.queue(move |qobj: &mut Job| {
                        qobj.status =
                            q(&format!("Detecting black bars: sample {done} of {total}…"));
                    });
                },
            );
            let _ = thread.queue(move |qobj: &mut Job| {
                qobj.busy = false;
                if sampled == 0 {
                    qobj.error = q("Auto-crop could not read any frames. Is FFmpeg installed? Check the Tools page.");
                    qobj.replan();
                    return;
                }
                qobj.crop_value = Some(crop);
                qobj.replan();
            });
        });
    }

    pub fn setcrop(&mut self, left: i32, right: i32, top: i32, bottom: i32) {
        let Some(info) = self.info.as_ref().map(|i| (i.video.width, i.video.height)) else {
            return;
        };
        let c = Crop {
            left: left.max(0) as u32,
            right: right.max(0) as u32,
            top: top.max(0) as u32,
            bottom: bottom.max(0) as u32,
        }
        .to_mod2();
        match c.validate(info.0, info.1) {
            Ok((w, h)) if w >= 64 && h >= 64 => {
                self.crop_value = Some(c);
                self.replan();
            }
            _ => self.error = q("That crop would leave almost no picture."),
        }
    }

    pub fn preview(&mut self, position: f64, filtered: bool) {
        let Some(info) = self.info.clone() else {
            return;
        };
        if !Path::new(&info.path).exists() {
            return;
        }
        let script = self.plan.as_ref().and_then(|p| {
            p.steps.iter().find_map(|s| {
                s.file
                    .as_ref()
                    .filter(|f| f.0.extension().is_some_and(|e| e == "vpy"))
                    .map(|f| f.1.clone())
            })
        });
        if filtered && script.is_none() {
            self.error = q("Video passthrough has no filters to preview.");
            return;
        }
        // Crop-only jobs: the same FFmpeg decode and crop the encoder gets.
        let direct_crop = self
            .plan
            .as_ref()
            .filter(|p| anvil_core::pipeline::decodes_directly(p))
            .map(|p| p.crop);
        let generation = PREVIEW_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        self.framebusy = true;
        let thread = Poster;
        std::thread::spawn(move || {
            let dir = preview_dir();
            let _ = std::fs::create_dir_all(&dir);
            let out = dir
                .join(format!("frame-{generation}.png"))
                .to_string_lossy()
                .into_owned();
            let seconds = anvil_core::preview::time_at(&info, position);
            let label = format!(
                "{} · {}",
                format_duration(seconds as u64),
                if filtered { "after filters" } else { "source" }
            );
            let range = info.video.dynamic_range;
            let result = if let (true, Some(crop)) = (filtered, direct_crop) {
                let cmd = anvil_core::preview::direct_frame_command(&info, seconds, &crop, &out);
                run_with_timeout(&cmd.program, &cmd.args, SOURCE_FRAME_TIMEOUT)
                    .map_err(|e| e.to_string())
            } else if filtered {
                let vpy = dir.join(format!("preview-{generation}.vpy"));
                std::fs::write(&vpy, script.unwrap_or_default())
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        let frame = anvil_core::preview::frame_at(&info, position);
                        let cmd = anvil_core::preview::script_frame_command(
                            &vpy.to_string_lossy(),
                            frame,
                            range,
                            &out,
                        );
                        // The pipe needs a shell; run_with_timeout runs one program.
                        run_with_timeout(
                            "sh",
                            &["-c".into(), cmd.to_shell()],
                            FILTERED_FRAME_TIMEOUT,
                        )
                        .map_err(|e| e.to_string())
                    })
            } else {
                let cmd = anvil_core::preview::source_frame_command(&info, seconds, &out);
                run_with_timeout(&cmd.program, &cmd.args, SOURCE_FRAME_TIMEOUT)
                    .map_err(|e| e.to_string())
            };
            let ok = matches!(&result, Ok(o) if o.success) && Path::new(&out).exists();
            let detail = match &result {
                Ok(o) => o
                    .stderr
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("no frame produced")
                    .to_string(),
                Err(e) => e.clone(),
            };
            let _ = thread.queue(move |qobj: &mut Job| {
                // A newer request superseded this one: drop it.
                if PREVIEW_GENERATION.load(Ordering::SeqCst) != generation {
                    let _ = std::fs::remove_file(&out);
                    return;
                }
                qobj.framebusy = false;
                if ok {
                    let old = qobj.frame.to_string();
                    qobj.frame = q(&format!("file://{out}"));
                    qobj.frameinfo = q(&label);
                    qobj.framesource = !filtered;
                    if let Some(old) = old.strip_prefix("file://") {
                        let _ = std::fs::remove_file(old);
                    }
                } else {
                    qobj.error = q(&format!("Preview failed: {detail}"));
                }
            });
        });
    }

    pub fn reorder(&mut self, from: i32, to: i32) {
        let current = {
            let r = &*self;
            match (&r.audio_plan, &r.info) {
                (Some(p), _) => p.clone(),
                (None, Some(info)) => match resolve_for(&r.preset_id, Some(info)) {
                    Ok((preset, _)) => default_audio_plan(&info.audio, &preset.audio),
                    Err(_) => return,
                },
                _ => return,
            }
        };
        let mut plan = current;
        if move_track(&mut plan, from.max(0) as usize, to.max(0) as usize).is_ok() {
            self.audio_plan = Some(plan);
            self.replan();
        }
    }

    pub fn enqueue(&mut self) -> bool {
        let Some(queue) = runner() else {
            self.error = q("The queue is not ready yet.");
            return false;
        };
        let (plan, preset_id, tools, info) = {
            let r = &*self;
            match (&r.plan, &r.info) {
                (Some(p), Some(i)) => (
                    p.clone(),
                    r.preset_id.clone(),
                    r.tool_versions.clone(),
                    i.clone(),
                ),
                _ => return false,
            }
        };
        let preset = match resolve_for(&preset_id, Some(&info)) {
            Ok((p, _)) => p,
            Err(e) => {
                self.error = q(&e.to_string());
                return false;
            }
        };
        // An encoder this machine cannot use would only fail later in the
        // queue; say so now, with how to install it.
        if let Some(kind) = plan.encoder {
            if let Err(why) = anvil_core::settings::encoder_available(kind) {
                let program = anvil_core::settings::encoder_program(kind).to_ascii_lowercase();
                let hint = anvil_core::tools::install_hint(&program)
                    .map(|h| format!(": {h}"))
                    .unwrap_or_default();
                self.error = q(&format!("This preset cannot encode here ({why}){hint}."));
                return false;
            }
        }
        let title = Path::new(&plan.source)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let job = JobFile::new(&preset_id, preset, plan, tools);
        match queue.add(&job) {
            Ok(id) => {
                thumbnail_later(id, info);
                self.status = q(&format!("Added {title} to the queue"));
                true
            }
            Err(e) => {
                self.error = q(&format!("Could not add to the queue: {e}"));
                false
            }
        }
    }

    pub fn scan(&mut self) {
        if self.scanning {
            return;
        }
        anvil_core::settings::forget_probes();
        let catalogue = scriptgen::CATALOGUE
            .iter()
            .map(|(id, label, what)| format!("{id}\t{label}\t{}", field(what)))
            .collect::<Vec<_>>()
            .join("\n");
        self.catalogue = q(&catalogue);
        self.pluginscan();
        self.scanning = true;
        let thread = Poster;
        std::thread::spawn(move || {
            let found = detect_all(Duration::from_secs(10));
            let rows = found
                .iter()
                .map(|t| {
                    let state = if t.found() {
                        "ok"
                    } else if t.required {
                        "missing"
                    } else {
                        "optional"
                    };
                    format!(
                        "{}\t{state}\t{}\t{}\t{}",
                        t.name,
                        field(t.version.as_deref().unwrap_or(if t.found() {
                            "version unknown"
                        } else {
                            "not installed"
                        })),
                        field(t.purpose),
                        t.path
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let versions: BTreeMap<String, String> = found
                .iter()
                .filter_map(|t| t.version.clone().map(|v| (t.name.to_string(), v)))
                .collect();
            let ffprobe_missing = found.iter().any(|t| t.program == "ffprobe" && !t.found());
            // What the machine really has: GPU encoders are always checked.
            let hardware = anvil_core::hw::detect("/dev/dri/renderD128", Duration::from_secs(15));
            let hardware = hardware
                .iter()
                .map(|r| {
                    format!(
                        "{}\t{}\t{}",
                        r.kind.label(),
                        u8::from(r.usable),
                        field(&r.summary())
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let _ = thread.queue(move |qobj: &mut Job| {
                qobj.tools = q(&rows);
                qobj.hardware = q(&hardware);
                qobj.tool_versions = versions;
                qobj.scanning = false;
                if ffprobe_missing {
                    qobj.error = q(
                        "FFprobe is not installed, so files cannot be read. See the Tools page.",
                    );
                }
            });
        });
    }

    pub fn describe(&self, id: &str) -> String {
        let id = id.to_string();
        match store().and_then(|s| s.resolve(&id, None)) {
            Ok(p) => q(&toml::to_string_pretty(&p).unwrap_or_else(|e| e.to_string())),
            Err(e) => q(&e.to_string()),
        }
    }

    pub fn dismiss(&mut self) {
        self.error = String::new();
    }

    /// Rebuild the plan from current state and publish it to the UI.
    fn replan(&mut self) {
        let (info, crop, edits, preset_id, track_ids) = {
            let r = &*self;
            (
                r.info.clone(),
                r.crop_value,
                Edits {
                    audio: r.audio_plan.clone(),
                    subs: r.sub_plan.clone(),
                    chapters: r.chapter_plan.clone(),
                    filters: r.filter_plan.clone(),
                },
                r.preset_id.clone(),
                r.track_ids.clone(),
            )
        };
        let Some(info) = info else { return };

        let result = resolve_for(&preset_id, Some(&info)).and_then(|(preset, applied)| {
            plan_for(&info, &preset, crop, edits, track_ids).map(|p| (p, preset.name, applied))
        });

        match result {
            Ok((plan, preset_name, applied)) => {
                self.rules = q(&applied.join("\n"));
                // A new plan makes an earlier estimate stale.
                if !self.estimating {
                    self.estimate = String::new();
                }
                let v = &info.video;
                let summary = format!(
                    "{} · {}×{} · {}-bit{}",
                    v.codec.to_uppercase(),
                    v.width,
                    v.height,
                    v.bit_depth,
                    info.duration_secs
                        .map(|d| format!(
                            " · {}h {:02}m",
                            (d / 3600.0) as u32,
                            ((d % 3600.0) / 60.0) as u32
                        ))
                        .unwrap_or_default()
                );
                let audio = audio_rows(&plan, &info);
                let subs = sub_rows(&plan);
                let (chapter_rows, chapter_mode, chapter_summary) = chapter_rows(&plan, &info);
                let steps = plan
                    .steps
                    .iter()
                    .map(|s| match &s.command {
                        Some(c) => format!("{}\t{}", field(&s.label), field(&c.to_shell())),
                        None => format!(
                            "{}\t{}",
                            field(&s.label),
                            s.file
                                .as_ref()
                                .map(|f| format!("writes {}", f.0.display()))
                                .unwrap_or_default()
                        ),
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let script = plan
                    .steps
                    .iter()
                    .find_map(|s| {
                        s.file
                            .as_ref()
                            .filter(|f| f.0.extension().is_some_and(|e| e == "vpy"))
                    })
                    .map(|f| f.1.clone())
                    .unwrap_or_else(|| {
                        "# No VapourSynth script: video is passed through untouched.".into()
                    });
                let c = plan.crop;
                let crop_text = if c.is_none() {
                    format!("No crop · {}×{}", plan.output_size.0, plan.output_size.1)
                } else {
                    format!("Cropped to {}×{}", plan.output_size.0, plan.output_size.1)
                };

                self.summary = q(&summary);
                self.badges = q(&plan.badges.join("\n"));
                self.audio = q(&audio);
                self.subs = q(&subs);
                self.chapters = q(&chapter_rows);
                self.chaptermode = q(chapter_mode);
                self.chaptersummary = q(&chapter_summary);
                self.audiosources = q(&audio_sources(&info));
                self.subsources = q(&sub_sources(&info));
                let mut warnings = plan.warnings.clone();
                // A GPU preset on a machine where that encoder did not answer.
                if let Some(kind) = plan.encoder.filter(|k| k.is_hardware()) {
                    let hw = self.hardware.to_string();
                    if let Some(row) = hw
                        .lines()
                        .find(|l| l.starts_with(&format!("{}\t", kind.label())))
                    {
                        let mut parts = row.split('\t');
                        let (_, usable, why) =
                            (parts.next(), parts.next(), parts.next().unwrap_or(""));
                        if usable == Some("0") {
                            warnings.insert(0, format!(
                                "This preset uses {}, which is not usable here ({why}). The job will fail; pick a CPU preset or see the Tools page.",
                                kind.label()
                            ));
                        }
                    }
                }
                self.warnings = q(&warnings.join("\n"));
                self.steps = q(&steps);
                self.filters = q(&plan.filters.join("\n"));
                self.script = q(&script);
                let generated = scriptgen::render_generated(
                    &plan.profile,
                    &scriptgen::ScriptContext {
                        source_path: info.path.clone(),
                        crop: plan.crop,
                        output_bit_depth: 10,
                    },
                );
                self.generated = q(&generated);
                self.chain = q(&chain_rows(&plan.profile));
                self.scriptmode = q(if plan.profile.script.is_some() {
                    "custom"
                } else {
                    "generated"
                });
                self.filtersource = q(match plan.profile.source {
                    SourceFilter::LSmash => "lsmash",
                    _ => "bestsource",
                });
                let rows = plugin_rows(&plan.profile, self.inventory.as_ref());
                self.plugins = q(&rows);
                self.crop = q(&crop_text);
                self.cropl = c.left as i32;
                self.cropr = c.right as i32;
                self.cropt = c.top as i32;
                self.cropb = c.bottom as i32;
                if !self.busy {
                    self.status = q(&format!("Ready · {preset_name}"));
                }
                self.plan = Some(plan);
            }
            Err(e) => {
                self.plan = None;
                self.steps = String::new();
                self.error = q(&format!("Cannot plan this job: {e}"));
            }
        }
    }
}
