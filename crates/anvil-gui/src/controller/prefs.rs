// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The Anvil contributors (see AUTHORS)
//! App preferences, saved to `~/.config/anvil/settings.toml` (shared with
//! the CLI; see `anvil_core::settings`).
//!
//! `forge`: Forge mode, which renames pages and buttons after the forge
//! (ore, alloys, the smelter, the hammer, tempering, the assay) and warms
//! the accent colour to ember. Off by default; it changes words only, never
//! what a job does.

use anvil_core::settings::Settings;

pub struct Prefs {
    pub forge: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            forge: Settings::load().forge,
        }
    }
}

impl Prefs {
    pub fn setforge(&mut self, on: bool) {
        self.forge = on;
        let _ = Settings { forge: on }.save();
    }
}
