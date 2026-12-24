//! The window's language, for the ready-made widgets: their texts, times and dates.
//! The choice is the one-word file `language` beside `look.json` (see `i18n.rs` of the
//! window); without one the locale decides.

use std::sync::atomic::{AtomicU8, Ordering};

use chrono::Datelike;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    En,
    Ru,
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::Ru,
        _ => Lang::En,
    }
}

pub fn set(lang: Lang) {
    CURRENT.store(u8::from(lang == Lang::Ru), Ordering::Relaxed);
}

/// for the app's core, which has no window: read the choice again
pub fn follow(files: &theme::look_change::Files) {
    let pref = std::fs::read_to_string(files.look.with_file_name("language")).unwrap_or_default();
    set(match pref.trim() {
        "ru" => Lang::Ru,
        "en" => Lang::En,
        _ => {
            let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
                .iter()
                .filter_map(|k| std::env::var(k).ok())
                .find(|v| !v.is_empty())
                .unwrap_or_default();
            if locale.starts_with("ru") {
                Lang::Ru
            } else {
                Lang::En
            }
        }
    });
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Ru => "ru",
        }
    }

    pub fn pick(self, en: &'static str, ru: &'static str) -> &'static str {
        match self {
            Lang::En => en,
            Lang::Ru => ru,
        }
    }

    pub fn weekday(self, d: &impl Datelike) -> &'static str {
        let i = d.weekday().num_days_from_monday() as usize;
        match self {
            Lang::En => [
                "Monday",
                "Tuesday",
                "Wednesday",
                "Thursday",
                "Friday",
                "Saturday",
                "Sunday",
            ][i],
            Lang::Ru => [
                "Понедельник",
                "Вторник",
                "Среда",
                "Четверг",
                "Пятница",
                "Суббота",
                "Воскресенье",
            ][i],
        }
    }

    /// the month as it stands after a day: `9 December`, `9 декабря`
    pub fn month(self, d: &impl Datelike) -> &'static str {
        let i = d.month0() as usize;
        match self {
            Lang::En => [
                "January",
                "February",
                "March",
                "April",
                "May",
                "June",
                "July",
                "August",
                "September",
                "October",
                "November",
                "December",
            ][i],
            Lang::Ru => [
                "января",
                "февраля",
                "марта",
                "апреля",
                "мая",
                "июня",
                "июля",
                "августа",
                "сентября",
                "октября",
                "ноября",
                "декабря",
            ][i],
        }
    }

    /// `in 2 h 30 min`, `5 min ago`; negative seconds are in the past
    pub fn relative(self, secs: i64) -> String {
        let mins = secs.abs() / 60;
        if mins == 0 {
            return self.pick("now", "сейчас").into();
        }
        let (h, m) = (self.pick("h", "ч"), self.pick("min", "мин"));
        let span = if mins < 60 {
            format!("{mins} {m}")
        } else if mins < 24 * 60 {
            match mins % 60 {
                0 => format!("{} {h}", mins / 60),
                rest => format!("{} {h} {rest} {m}", mins / 60),
            }
        } else {
            let d = mins / (24 * 60);
            let days = match self {
                Lang::En if d == 1 => "day",
                Lang::En => "days",
                Lang::Ru => match (d % 10, d % 100) {
                    (_, 11..=14) => "дней",
                    (1, _) => "день",
                    (2..=4, _) => "дня",
                    _ => "дней",
                },
            };
            format!("{d} {days}")
        };
        match (self, secs > 0) {
            (Lang::En, true) => format!("in {span}"),
            (Lang::En, false) => format!("{span} ago"),
            (Lang::Ru, true) => format!("через {span}"),
            (Lang::Ru, false) => format!("{span} назад"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_in_russian() {
        let r = |s| Lang::Ru.relative(s);
        assert_eq!(r(25 * 60), "через 25 мин");
        assert_eq!(r(-2 * 3600), "2 ч назад");
        assert_eq!(r(86_400), "через 1 день");
        assert_eq!(r(3 * 86_400), "через 3 дня");
        assert_eq!(r(12 * 86_400), "через 12 дней");
        assert_eq!(Lang::En.relative(2 * 86_400), "in 2 days");
    }
}
