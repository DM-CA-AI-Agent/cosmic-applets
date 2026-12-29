// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

//! The clock's text, in the user's locale or their own strftime pattern.

use cosmic_applets_config::time::TimeAppletConfig;
use icu::{
    datetime::{
        DateTimeFormatter, DateTimeFormatterPreferences, fieldsets,
        input::{Date as IcuDate, DateTime, Time},
        options::TimePrecision,
    },
    locale::{Locale, preferences::extensions::unicode::keywords::HourCycle},
};
use jiff::{ZonedDateTime, civil::Date, fmt::strtime};

/// The strftime specifiers that show seconds. Not exhaustive: `%X` and others
/// may show them in some locales.
const STRFTIME_SECONDS: &[char] = &['S', 'T', '+', 's'];

pub fn system_locale() -> Locale {
    ["LC_TIME", "LC_ALL", "LANG"]
        .into_iter()
        .filter_map(|variable| std::env::var(variable).ok())
        .find_map(|value| parse_locale(&value))
        .unwrap_or_else(|| {
            tracing::warn!("No valid locale found in environment, using fallback");
            icu::locale::locale!("en-US")
        })
}

/// Reads a POSIX locale name such as `de_DE.UTF-8`.
fn parse_locale(value: &str) -> Option<Locale> {
    let tag = value.split('.').next()?.replace('_', "-");
    Locale::try_from_str(&tag)
        .or_else(|_| Locale::try_from_str(tag.split('-').next().unwrap_or_default()))
        .ok()
}

/// Whether the clock has to tick every second rather than every minute.
pub fn shows_seconds(config: &TimeAppletConfig) -> bool {
    if config.format_strftime.is_empty() {
        return config.show_seconds;
    }
    config.format_strftime.split('%').skip(1).any(|part| {
        part.chars()
            .next()
            .is_some_and(|specifier| STRFTIME_SECONDS.contains(&specifier))
    })
}

fn datetime(date: Date, now: &ZonedDateTime) -> Option<DateTime<icu::calendar::Gregorian>> {
    Some(DateTime {
        date: IcuDate::try_new_gregorian(date.year().into(), date.month() as u8, date.day() as u8)
            .ok()?,
        time: Time::try_new(now.hour() as u8, now.minute() as u8, now.second() as u8, 0).ok()?,
    })
}

/// The user's own pattern, if they set one that works. `to_string` on the
/// formatter would panic on an unknown specifier.
fn custom(config: &TimeAppletConfig, now: &ZonedDateTime) -> Option<String> {
    (!config.format_strftime.is_empty())
        .then(|| strtime::format(&config.format_strftime, now).ok())
        .flatten()
}

fn preferences(locale: &Locale, config: &TimeAppletConfig) -> DateTimeFormatterPreferences {
    let mut preferences = DateTimeFormatterPreferences::from(locale.clone());
    preferences.hour_cycle = Some(if config.military_time {
        HourCycle::H23
    } else {
        HourCycle::H12
    });
    preferences
}

macro_rules! format {
    ($preferences:expr, $fields:expr, $value:expr) => {
        DateTimeFormatter::try_new($preferences, $fields)
            .ok()
            .zip($value)
            .map(|(formatter, value)| formatter.format(&value).to_string())
            .unwrap_or_default()
    };
}

/// The label in a horizontal panel.
pub fn horizontal(locale: &Locale, config: &TimeAppletConfig, now: &ZonedDateTime) -> String {
    if let Some(text) = custom(config, now) {
        return text;
    }
    let preferences = preferences(locale, config);
    let value = datetime(now.date(), now);
    let precise = |seconds: bool| {
        if seconds {
            TimePrecision::Second
        } else {
            TimePrecision::Minute
        }
    };
    let precision = precise(config.show_seconds);
    match (config.show_date_in_top_panel, config.show_weekday) {
        (true, true) => format!(
            preferences,
            fieldsets::MDET::medium().with_time_precision(precision),
            value
        ),
        (true, false) => format!(
            preferences,
            fieldsets::MDT::medium().with_time_precision(precision),
            value
        ),
        (false, _) => format!(
            preferences,
            fieldsets::T::medium().with_time_precision(precision),
            value
        ),
    }
}

/// The lines in a vertical panel: the date's parts, if wanted, and the time's.
pub fn vertical(
    locale: &Locale,
    config: &TimeAppletConfig,
    now: &ZonedDateTime,
) -> (Vec<String>, Vec<String>) {
    let words = |text: String| text.split_whitespace().map(str::to_owned).collect();
    if let Some(text) = custom(config, now) {
        return (Vec::new(), words(text));
    }
    let preferences = preferences(locale, config);
    let value = datetime(now.date(), now);
    let date = if config.show_date_in_top_panel {
        words(format!(preferences, fieldsets::MD::medium(), value))
    } else {
        Vec::new()
    };
    let precision = if config.show_seconds {
        TimePrecision::Second
    } else {
        TimePrecision::Minute
    };
    let time = format!(
        preferences,
        fieldsets::T::medium().with_time_precision(precision),
        value
    );
    // todo: split using formatToParts when it is implemented
    // https://github.com/unicode-org/icu4x/issues/4936#issuecomment-2128812667
    let time = time
        .split_whitespace()
        .flat_map(|part| part.split(':'))
        .map(str::to_owned)
        .collect();
    (date, time)
}

/// The selected date's long form and its weekday.
pub fn heading(locale: &Locale, date: Date, now: &ZonedDateTime) -> (String, String) {
    let preferences = DateTimeFormatterPreferences::from(locale.clone());
    (
        format!(preferences, fieldsets::YMD::long(), datetime(date, now)),
        format!(preferences, fieldsets::E::long(), datetime(date, now)),
    )
}

/// The short weekday name of `date`.
pub fn weekday(locale: &Locale, date: Date, now: &ZonedDateTime) -> String {
    let preferences = DateTimeFormatterPreferences::from(locale.clone());
    format!(preferences, fieldsets::E::short(), datetime(date, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moment() -> ZonedDateTime {
        "2026-12-28T15:04:05+00:00[UTC]".parse().unwrap()
    }

    #[test]
    fn reads_posix_locale_names() {
        assert_eq!(parse_locale("de_DE.UTF-8").unwrap().to_string(), "de-DE");
        assert!(parse_locale("!!").is_none());
    }

    #[test]
    fn a_pattern_decides_about_seconds_itself() {
        let mut config = TimeAppletConfig {
            show_seconds: true,
            format_strftime: "%H:%M".into(),
            ..Default::default()
        };
        assert!(!shows_seconds(&config));
        config.format_strftime = "%T".into();
        config.show_seconds = false;
        assert!(shows_seconds(&config));
    }

    #[test]
    fn formats_in_the_locale() {
        let locale = icu::locale::locale!("en-US");
        let mut config = TimeAppletConfig {
            military_time: true,
            show_date_in_top_panel: false,
            ..Default::default()
        };
        assert_eq!(horizontal(&locale, &config, &moment()), "15:04");
        config.show_seconds = true;
        assert_eq!(vertical(&locale, &config, &moment()).1, ["15", "04", "05"]);
        config.format_strftime = "%d/%m".into();
        assert_eq!(horizontal(&locale, &config, &moment()), "28/12");
    }
}
