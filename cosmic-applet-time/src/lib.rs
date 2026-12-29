// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

pub use cosmic_applets_config::time as config;

mod format;
mod localize;
mod time;

use std::{process::Command, time::Duration};

use config::TimeAppletConfig;
use cosmic_gpui::applet::{
    Applet, Popup, autosize, follow_config, launch_activated, menu_button, menu_divider,
    popup_container, spawn_tokio,
};
use cosmic_gpui::{CosmicTheme, caption, icon, lookup_icon, rgba};
use cosmic_login1_zbus::manager::ManagerProxy;
use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, Context, Div, Entity, MouseButton, SharedString, Stateful, Task, Window, div, prelude::*,
    px,
};
use icu::locale::Locale;
use jiff::{
    Timestamp, ToSpan, ZonedDateTime,
    civil::{Date, Weekday},
    tz::TimeZone,
};
use timedate1_zbus::TimeDateProxy;

const APP_ID: &str = "com.system76.CosmicAppletTime";
const DAY_SIZE: f32 = 44.0;

pub fn run() {
    localize::localize();
    Applet::from_env().run(APP_ID, |applet, _, cx| cx.new(|cx| Clock::new(applet, cx)));
}

/// What the system says that changes the time shown.
enum SystemEvent {
    Timezone(String),
    Woke,
}

struct Clock {
    applet: Applet,
    popup: Popup,
    config: TimeAppletConfig,
    locale: Locale,
    timezone: Option<TimeZone>,
    now: ZonedDateTime,
    /// The day shown in the calendar.
    selected: Date,
    ticker: Task<()>,
}

impl Clock {
    fn new(applet: Applet, cx: &mut Context<Self>) -> Self {
        let config = follow_config(APP_ID, cx, |this: &mut Self, config, cx| {
            this.config = config;
            this.ticker = Self::tick(format::shows_seconds(&this.config), cx);
            this.refresh(cx);
        });
        Self::follow_system(cx);
        let now = ZonedDateTime::now();
        Self {
            applet,
            popup: Popup::default(),
            locale: format::system_locale(),
            timezone: None,
            selected: now.date(),
            ticker: Self::tick(format::shows_seconds(&config), cx),
            config,
            now,
        }
    }

    /// Reads the clock at the start of every second or minute.
    fn tick(every_second: bool, cx: &mut Context<Self>) -> Task<()> {
        let period: u64 = if every_second { 1 } else { 60 };
        cx.spawn(async move |this, cx| {
            loop {
                let now = Timestamp::now();
                let past = (now.as_second().max(0) as u64 % period) * 1000
                    + now.subsec_millisecond().max(0) as u64;
                // A little late rather than early, so the new value is shown.
                let wait = Duration::from_millis(period * 1000 - past.min(period * 1000) + 5);
                cx.background_executor().timer(wait).await;
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        })
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let now = ZonedDateTime::now();
        self.now = match &self.timezone {
            Some(timezone) => now.with_time_zone(timezone.clone()),
            None => now,
        };
        cx.notify();
    }

    /// Follows timezone changes and waking from sleep.
    fn follow_system(cx: &mut Context<Self>) {
        let (sender, mut events) = mpsc::unbounded();
        let timezones = sender.clone();
        spawn_tokio(async move {
            while let Err(error) = follow_timezone(&timezones).await {
                tracing::error!(%error, "automatic timezone updates failed; retrying in a minute");
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
        spawn_tokio(async move {
            if let Err(error) = follow_wakeups(&sender).await {
                tracing::error!(%error, "cannot follow waking from sleep");
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                let updated = this.update(cx, |this, cx| match event {
                    SystemEvent::Timezone(name) => match TimeZone::get(&name) {
                        Ok(timezone) => {
                            this.timezone = Some(timezone);
                            this.refresh(cx);
                            this.selected = this.now.date();
                        }
                        Err(error) => tracing::warn!(%error, "unknown timezone {name}"),
                    },
                    SystemEvent::Woke => {
                        this.ticker = Self::tick(format::shows_seconds(&this.config), cx);
                        this.refresh(cx);
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn step_month(&mut self, months: i32, cx: &mut Context<Self>) {
        if let Ok(date) = self.selected.checked_add(months.months()) {
            self.selected = date;
            cx.notify();
        }
    }

    fn select_day(&mut self, date: Date, cx: &mut Context<Self>) {
        self.selected = date;
        cx.notify();
    }

    /// The clock as the panel shows it.
    fn face(&self, cx: &App) -> Div {
        if self.applet.is_horizontal() {
            let text = format::horizontal(&self.locale, &self.config, &self.now);
            return div().child(self.applet.text(text));
        }
        let (date, time) = format::vertical(&self.locale, &self.config, &self.now);
        let line = |text: String| self.applet.text(text);
        let divider = rgba(CosmicTheme::get(cx).background(false).divider);
        let has_date = !date.is_empty();
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .children(date.into_iter().map(line))
            .when(has_date, |d| {
                d.child(div().h(px(2.0)).w(self.applet.icon_size(true)).bg(divider))
            })
            .children(time.into_iter().map(line))
    }
}

async fn follow_timezone(events: &mpsc::UnboundedSender<SystemEvent>) -> zbus::Result<()> {
    let connection = zbus::Connection::system().await?;
    let proxy = TimeDateProxy::new(&connection).await?;
    // The stream starts with the current timezone.
    let mut changes = proxy.receive_timezone_changed().await;
    while let Some(change) = changes.next().await {
        let name = change.get().await?;
        if events.unbounded_send(SystemEvent::Timezone(name)).is_err() {
            break;
        }
    }
    Ok(())
}

async fn follow_wakeups(events: &mpsc::UnboundedSender<SystemEvent>) -> zbus::Result<()> {
    let connection = zbus::Connection::system().await?;
    let proxy = ManagerProxy::new(&connection).await?;
    let mut signals = proxy.receive_prepare_for_sleep().await?;
    while let Some(signal) = signals.next().await {
        if !signal.args()?.start() && events.unbounded_send(SystemEvent::Woke).is_err() {
            break;
        }
    }
    Ok(())
}

impl Render for Clock {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let face = self.face(cx);
        let size = self.applet.window_size();
        let padding = self.applet.padding();
        let button = self.applet.button("button", cx);
        let button = if self.applet.is_horizontal() {
            button.px(padding.0)
        } else {
            button.h_auto().min_h(size.height).py(padding.0)
        };
        let button = button.child(face).on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.selected = this.now.date();
                let applet = this.applet.clone();
                let source = cx.entity();
                this.popup.toggle(&applet, window, cx, |_, cx| {
                    cx.new(|cx| Calendar::new(source, cx))
                });
            }),
        );
        div()
            .size_full()
            .font_family(CosmicTheme::font_family(cx))
            .child(autosize(button))
    }
}

/// The contents of the popup.
struct Calendar {
    clock: Entity<Clock>,
}

impl Calendar {
    fn new(clock: Entity<Clock>, cx: &mut Context<Self>) -> Self {
        cx.observe(&clock, |_, _, cx| cx.notify()).detach();
        Self { clock }
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut command = Command::new("cosmic-settings");
        command.arg("time");
        let opened = launch_activated(command, window, cx);
        cx.spawn_in(window, async move |_, cx| {
            opened.await;
            cx.update(|window, _| window.remove_window()).ok();
        })
        .detach();
    }

    fn month_button(
        &self,
        id: &'static str,
        icon_name: &str,
        months: i32,
        cx: &App,
    ) -> Stateful<Div> {
        let theme = CosmicTheme::get(cx);
        let hover = rgba(theme.text_button.hover);
        let color = rgba(theme.background(theme.frosted_applets).on);
        let clock = self.clock.clone();
        div()
            .id(id)
            .p_2()
            .rounded_full()
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .children(lookup_icon(icon_name).map(|path| icon(path, px(16.0), color)))
            .on_click(move |_, _, cx| clock.update(cx, |this, cx| this.step_month(months, cx)))
    }

    fn day(&self, date: Date, selected: Date, today: Date, cx: &App) -> Stateful<Div> {
        let theme = CosmicTheme::get(cx);
        let style = if date == selected {
            &theme.accent_button
        } else if date == today {
            &theme.button
        } else {
            &theme.text_button
        };
        let (base, hover, on) = (rgba(style.base), rgba(style.hover), rgba(style.on));
        let this_month = date.first_of_month() == selected.first_of_month();
        let clock = self.clock.clone();
        div()
            .id(SharedString::from(date.to_string()))
            .flex()
            .items_center()
            .justify_center()
            .size(px(DAY_SIZE))
            .rounded_full()
            .bg(base)
            .text_color(on)
            .child(date.day().to_string())
            .map(|d| {
                if this_month {
                    d.cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(move |_, _, cx| {
                            clock.update(cx, |this, cx| this.select_day(date, cx))
                        })
                } else {
                    d.opacity(0.4)
                }
            })
    }
}

fn first_day_of_week(configured: u8) -> Weekday {
    match configured {
        0 => Weekday::Monday,
        1 => Weekday::Tuesday,
        2 => Weekday::Wednesday,
        3 => Weekday::Thursday,
        4 => Weekday::Friday,
        5 => Weekday::Saturday,
        _ => Weekday::Sunday,
    }
}

impl Render for Calendar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let clock = self.clock.read(cx);
        let (selected, today, now) = (clock.selected, clock.now.date(), clock.now.clone());
        let locale = clock.locale.clone();
        let first_weekday = first_day_of_week(clock.config.first_day_of_week);
        let (date, weekday) = format::heading(&locale, selected, &now);

        let header = div()
            .flex()
            .items_center()
            .px_5()
            .py_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_size(px(18.0)).child(date))
                    .child(weekday),
            )
            .child(div().flex_1())
            .child(self.month_button("previous", "go-previous-symbolic", -1, cx))
            .child(self.month_button("next", "go-next-symbolic", 1, cx));

        let first = time::get_calendar_first(selected.year(), selected.month(), first_weekday);
        let days: Vec<Date> = (0..42)
            .filter_map(|offset| first.checked_add(offset.days()).ok())
            .collect();
        let names = days.iter().take(7).map(|day| {
            div()
                .flex()
                .justify_center()
                .w(px(DAY_SIZE))
                .child(caption(format::weekday(&locale, *day, &now)))
        });
        let grid = div()
            .flex()
            .flex_col()
            .items_center()
            .child(div().flex().children(names))
            .children(days.chunks(7).map(|week| {
                div()
                    .flex()
                    .children(week.iter().map(|day| self.day(*day, selected, today, cx)))
            }));

        let settings = menu_button("settings", cx)
            .child(fl!("datetime-settings"))
            .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx)));
        popup_container(
            div()
                .flex()
                .flex_col()
                .child(header)
                .child(grid)
                .child(menu_divider(cx))
                .child(settings),
            cx,
        )
    }
}
