// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The Anvil contributors (see AUTHORS)
//! The app's controllers, independent of the UI toolkit.
//!
//! Each controller is a plain struct owned by the UI thread (in a
//! thread-local). UI callbacks reach it through [`with_job`] and friends;
//! work that runs an external tool happens on a worker thread, whose result
//! comes back through a [`Poster`]: the closure runs on the UI thread with
//! the controller borrowed, and the UI is refreshed afterwards.
//!
//! The controllers were ported from the Qt app's CXX-Qt bridge (see
//! `packaging/scripts/port-qt-bridge.py`), so their fields keep that
//! bridge's simple text formats: one row per line, fields separated by tabs.

pub mod editor;
pub mod job;
pub mod prefs;
pub mod queue;

use std::cell::RefCell;

pub use editor::Editor;
pub use job::Job;
pub use prefs::Prefs;
pub use queue::Queue;

thread_local! {
    static JOB: RefCell<Option<Job>> = const { RefCell::new(None) };
    static QUEUE: RefCell<Option<Queue>> = const { RefCell::new(None) };
    static EDITOR: RefCell<Option<Editor>> = const { RefCell::new(None) };
    static PREFS: RefCell<Option<Prefs>> = const { RefCell::new(None) };
    /// Called after every change, to copy the controllers into the UI.
    static REFRESH: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
}

/// Create the controllers (on the UI thread, before the event loop runs).
/// `refresh` is called after every change.
pub fn init(refresh: impl Fn() + 'static) {
    REFRESH.with(|r| *r.borrow_mut() = Some(Box::new(refresh)));
    PREFS.with(|p| *p.borrow_mut() = Some(Prefs::default()));
    EDITOR.with(|e| *e.borrow_mut() = Some(Editor::default()));
    QUEUE.with(|q| *q.borrow_mut() = Some(Queue::default()));
    with_queue(|q| q.initialize());
    JOB.with(|j| *j.borrow_mut() = Some(Job::default()));
    with_job(|j| j.initialize());
}

fn refresh() {
    REFRESH.with(|r| {
        if let Some(f) = r.borrow().as_ref() {
            f()
        }
    });
}

macro_rules! accessors {
    ($with:ident, $read:ident, $cell:ident, $ty:ty) => {
        /// Change the controller, then refresh the UI.
        pub fn $with<R>(f: impl FnOnce(&mut $ty) -> R) -> R {
            let r = $cell.with(|c| f(c.borrow_mut().as_mut().expect("controller not created")));
            refresh();
            r
        }
        /// Read the controller (for the UI refresh).
        pub fn $read<R>(f: impl FnOnce(&$ty) -> R) -> Option<R> {
            $cell.with(|c| c.try_borrow().ok()?.as_ref().map(f))
        }
    };
}
accessors!(with_job, read_job, JOB, Job);
accessors!(with_queue, read_queue, QUEUE, Queue);
accessors!(with_editor, read_editor, EDITOR, Editor);
accessors!(with_prefs, read_prefs, PREFS, Prefs);

/// Runs a closure on the UI thread with a controller, from any thread.
#[derive(Clone, Copy, Default)]
pub struct Poster;

/// Which controller a posted closure is for.
pub trait Controller: 'static {
    fn with_mut(f: impl FnOnce(&mut Self));
}
impl Controller for Job {
    fn with_mut(f: impl FnOnce(&mut Self)) {
        with_job(f)
    }
}
impl Controller for Queue {
    fn with_mut(f: impl FnOnce(&mut Self)) {
        with_queue(f)
    }
}
impl Controller for Editor {
    fn with_mut(f: impl FnOnce(&mut Self)) {
        with_editor(f)
    }
}

impl Poster {
    /// Same shape as CXX-Qt's `CxxQtThread::queue`, which the controllers
    /// were written against.
    pub fn queue<C: Controller>(&self, f: impl FnOnce(&mut C) + Send + 'static) -> Result<(), ()> {
        slint::invoke_from_event_loop(move || C::with_mut(f)).map_err(|_| ())
    }
}
