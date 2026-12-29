// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

mod app;
mod bluetooth;
mod config;
mod localize;
mod view;

use crate::localize::localize;

pub fn run() {
    localize();
    app::run();
}
