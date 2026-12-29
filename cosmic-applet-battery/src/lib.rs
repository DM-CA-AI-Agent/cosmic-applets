// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

mod app;
mod backend;
mod config;
mod dgpu;
mod levels;
mod localize;
mod view;

use localize::localize;

pub fn run() {
    localize();
    cosmic_gpui::applet::Applet::from_env().run(config::APP_ID, |applet, _, cx| {
        use gpui::AppContext;
        cx.new(|cx| app::Battery::new(applet, cx))
    });
}
