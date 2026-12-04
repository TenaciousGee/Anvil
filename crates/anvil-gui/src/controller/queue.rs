// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The Anvil contributors (see AUTHORS)
//! The queue: a thin layer over `anvil_core::queue`.
//!
//! The queue lives in SQLite under `~/.local/share/anvil/`, so it
//! survives restarts. Jobs run on background threads; their events are
//! posted back to the UI thread, where this controller republishes
//! the rows and live progress for the UI.
//!
//! The runner is shared process-wide through [`runner()`], so the job
//! editor can add jobs without holding a reference to this object.

use crate::controller::Poster;

use std::path::PathBuf;
use std::sync::OnceLock;

use anvil_core::queue::{JobStatus, QueueEvent, QueueRunner, QueueStore};

static RUNNER: OnceLock<QueueRunner> = OnceLock::new();

/// The process-wide queue, once the Queue controller has started it.
pub fn runner() -> Option<&'static QueueRunner> {
    RUNNER.get()
}

/// `$XDG_DATA_HOME/anvil` (or `~/.local/share/anvil`).
pub fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir)
        .join("anvil")
}

#[derive(Default)]
pub struct Queue {
    pub rows: String,
    pub live: String,
    pub held: bool,
    pub active: i32,
    pub waiting: i32,
    pub notice: String,
}

impl Drop for Queue {
    /// App closing: stop running jobs and record them as interrupted so
    /// they can be retried next time.
    fn drop(&mut self) {
        if let Some(r) = RUNNER.get() {
            r.shutdown();
        }
    }
}

fn q(s: &str) -> String {
    String::from(s)
}

fn field(s: &str) -> String {
    s.replace(['\t', '\n'], " ")
}

impl Queue {
    pub fn initialize(&mut self) {
        let path = std::env::var_os("ANVIL_QUEUE_DB")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir().join("queue.sqlite3"));
        let store = match QueueStore::open(&path) {
            Ok(s) => s,
            Err(e) => {
                self.notice = q(&format!("Could not open the queue database: {e}"));
                QueueStore::open_in_memory().expect("in-memory queue")
            }
        };
        let thread = Poster;
        let runner = QueueRunner::new(store, move |event| {
            let _ = thread.queue(move |qobj: &mut Queue| match event {
                QueueEvent::Changed => qobj.refresh(),
                QueueEvent::Progress(_) => qobj.publish_live(),
            });
        });
        let _ = RUNNER.set(runner);
        self.refresh();
    }
}

impl Queue {
    fn with<T>(&self, f: impl FnOnce(&QueueRunner) -> T) -> Option<T> {
        RUNNER.get().map(f)
    }

    fn report(&mut self, result: anvil_core::Result<()>) {
        match result {
            Ok(()) => self.notice = String::new(),
            Err(e) => self.notice = q(&e.to_string()),
        }
    }

    pub fn start(&mut self) {
        self.with(|r| r.start());
    }

    pub fn hold(&mut self) {
        self.with(|r| r.hold());
    }

    pub fn pause(&mut self, id: i64) {
        self.with(|r| r.pause(id));
    }

    pub fn resume(&mut self, id: i64) {
        self.with(|r| r.resume(id));
    }

    pub fn cancel(&mut self, id: i64) {
        let res = self.with(|r| r.cancel(id)).unwrap_or(Ok(()));
        self.report(res);
    }

    pub fn retry(&mut self, id: i64) {
        let res = self.with(|r| r.retry(id)).unwrap_or(Ok(()));
        self.report(res);
    }

    pub fn remove(&mut self, id: i64) {
        let res = self.with(|r| r.remove(id)).unwrap_or(Ok(()));
        self.report(res);
    }

    pub fn up(&mut self, id: i64) {
        let res = self.with(|r| r.move_by(id, -1)).unwrap_or(Ok(()));
        self.report(res);
    }

    pub fn down(&mut self, id: i64) {
        let res = self.with(|r| r.move_by(id, 1)).unwrap_or(Ok(()));
        self.report(res);
    }

    pub fn clear(&mut self) {
        let res = self
            .with(|r| r.clear_finished().map(|_| ()))
            .unwrap_or(Ok(()));
        self.report(res);
    }

    pub fn reveal(&mut self, id: i64) {
        let row = self
            .with(|r| r.list().ok())
            .flatten()
            .and_then(|rows| rows.into_iter().find(|r| r.id == id));
        let Some(row) = row else { return };
        let dir = PathBuf::from(&row.output)
            .parent()
            .map(PathBuf::from)
            .unwrap_or_default();
        if std::process::Command::new("xdg-open")
            .arg(&dir)
            .spawn()
            .is_err()
        {
            self.notice = q(&format!("Output folder: {}", dir.display()));
        }
    }

    pub fn checks(&self, id: i64) -> String {
        let rows = self.with(|r| r.list().ok()).flatten().unwrap_or_default();
        let Some(row) = rows.into_iter().find(|r| r.id == id) else {
            return String::new();
        };
        let mut out = String::new();
        if !row.message.is_empty() && row.status != JobStatus::Done {
            out.push_str(&row.message);
            out.push_str("\n\n");
        }
        if let Some(report) = &row.verify {
            for c in &report.checks {
                let mark = if c.ok {
                    "✔"
                } else if c.critical {
                    "✘"
                } else {
                    "!"
                };
                out.push_str(&format!("{mark}  {}: {}\n", c.name, c.detail));
            }
        }
        q(out.trim_end())
    }

    pub fn refresh(&mut self) {
        let Some(runner) = RUNNER.get() else { return };
        let rows = runner.list().unwrap_or_default();
        let text = rows
            .iter()
            .map(|r| {
                let verify = match (&r.verify, r.status) {
                    (Some(v), _) => {
                        let failed = v.checks.iter().filter(|c| !c.ok && c.critical).count();
                        if failed == 0 {
                            format!("{} checks passed", v.checks.len())
                        } else {
                            format!("{failed} of {} checks failed", v.checks.len())
                        }
                    }
                    _ => String::new(),
                };
                format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                    r.id,
                    field(&r.title),
                    field(&r.preset_name),
                    r.status.as_str(),
                    field(&r.badges.join(" · ")),
                    field(&r.output),
                    r.thumbnail
                        .as_ref()
                        .map(|t| format!("file://{t}"))
                        .unwrap_or_default(),
                    field(&r.message),
                    field(&verify),
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let active = rows.iter().filter(|r| r.status.is_active()).count() as i32;
        let waiting = rows
            .iter()
            .filter(|r| r.status == JobStatus::Pending)
            .count() as i32;
        self.rows = q(&text);
        self.active = active;
        self.waiting = waiting;
        self.held = runner.is_held();
        self.publish_live();
    }

    fn publish_live(&mut self) {
        let Some(runner) = RUNNER.get() else { return };
        let rows = runner.list().unwrap_or_default();
        let text = rows
            .iter()
            .filter(|r| r.status.is_active())
            .filter_map(|r| runner.progress(r.id).map(|p| (r.id, p)))
            .map(|(id, p)| {
                // Whole-job percent is shown separately, so leave the step's out.
                let detail = p
                    .detail
                    .as_ref()
                    .map(|d| {
                        anvil_core::progress::Progress {
                            fraction: None,
                            ..d.clone()
                        }
                        .summary()
                    })
                    .unwrap_or_default();
                format!(
                    "{id}\t{:.4}\t{}\t{}\t{}/{}",
                    p.fraction,
                    field(&p.step),
                    field(&detail),
                    p.steps_done,
                    p.steps_total
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        if self.live != text {
            self.live = q(&text);
        }
    }
}
