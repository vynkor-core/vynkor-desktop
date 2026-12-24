//! values a block shows, taken out of plugin answers

use std::collections::BTreeMap;

use serde_json::Value;

use chrono::{DateTime, TimeZone};

use crate::spec::{FieldKind, Item, TimeFormat};

const MAX_ITEMS: usize = 50;
const MAX_TEXT: usize = 2000;

#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    Text(String),
    Number(f64),
    Bool(bool),
    List(Vec<BTreeMap<String, String>>),
}

impl FieldValue {
    pub fn to_json(&self) -> Value {
        match self {
            FieldValue::Text(t) => Value::from(t.as_str()),
            FieldValue::Number(n) => Value::from(*n),
            FieldValue::Bool(b) => Value::from(*b),
            FieldValue::List(rows) => Value::from(
                rows.iter()
                    .map(|r| {
                        Value::Object(
                            r.iter()
                                .map(|(k, v)| (k.clone(), Value::from(v.as_str())))
                                .collect(),
                        )
                    })
                    .collect::<Vec<_>>(),
            ),
        }
    }
}

fn cut(s: String) -> String {
    if s.chars().count() > MAX_TEXT {
        s.chars().take(MAX_TEXT).collect()
    } else {
        s
    }
}

fn text(v: Option<&Value>) -> String {
    cut(match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    })
}

/// the value at `path` (a JSON Pointer) as the field's kind; anything
/// missing or of the wrong shape gives the kind's empty value. Times are
/// written in local time.
pub fn extract(kind: &FieldKind, answer: &Value, path: &str) -> FieldValue {
    extract_in(kind, answer, path, chrono::Local::now())
}

/// [`extract`] with the clock and time zone given
pub fn extract_in<Tz: TimeZone>(
    kind: &FieldKind,
    answer: &Value,
    path: &str,
    now: DateTime<Tz>,
) -> FieldValue
where
    Tz::Offset: std::fmt::Display,
{
    let v = answer.pointer(path);
    match kind {
        FieldKind::Text => FieldValue::Text(text(v)),
        FieldKind::Number => FieldValue::Number(match v {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
            _ => 0.0,
        }),
        FieldKind::Bool => FieldValue::Bool(match v {
            Some(Value::Bool(b)) => *b,
            Some(Value::String(s)) => s.trim() == "true",
            _ => false,
        }),
        FieldKind::Time(f) => FieldValue::Text(time_text(v, f, &now)),
        FieldKind::Image => FieldValue::Text(image_path(v)),
        FieldKind::List(item) => {
            let turned = v.and_then(columns);
            let rows = match (&turned, v) {
                (Some(rows), _) => rows.as_slice(),
                (None, Some(Value::Array(rows))) => rows.as_slice(),
                _ => &[],
            };
            let value = |row: &Value, it: &Item| {
                let v = row.pointer(&it.path);
                match &it.time {
                    Some(f) => time_text(v, f, &now),
                    // `+ 0.0`: no "-0"
                    None if it.round => match v.and_then(Value::as_f64) {
                        Some(n) => format!("{}", n.round() + 0.0),
                        None => text(v),
                    },
                    None => text(v),
                }
            };
            FieldValue::List(
                rows.iter()
                    .take(MAX_ITEMS)
                    .map(|row| {
                        item.iter()
                            .map(|(name, it)| (name.clone(), value(row, it)))
                            .collect()
                    })
                    .collect(),
            )
        }
    }
}

/// an answer of columns (`{"time": [..], "max": [..]}`, as a forecast comes) as rows
fn columns(v: &Value) -> Option<Vec<Value>> {
    let cols: Vec<(&String, &Vec<Value>)> = v
        .as_object()?
        .iter()
        .filter_map(|(k, c)| Some((k, c.as_array()?)))
        .collect();
    let len = cols.iter().map(|(_, c)| c.len()).max()?.min(MAX_ITEMS);
    let row = |i: usize| {
        cols.iter()
            .filter_map(|(k, c)| Some(((*k).clone(), c.get(i)?.clone())))
            .collect::<serde_json::Map<_, _>>()
    };
    Some((0..len).map(|i| Value::Object(row(i))).collect())
}

/// a moment: ms or s since 1970 (number or digits), RFC 3339, or a bare date
fn moment<Tz: TimeZone>(v: Option<&Value>, tz: &Tz) -> Option<DateTime<Tz>> {
    let from_num = |n: f64| -> Option<DateTime<Tz>> {
        let ms = if n.abs() > 1e11 { n } else { n * 1000.0 };
        tz.timestamp_millis_opt(ms as i64).single()
    };
    match v? {
        Value::Number(n) => from_num(n.as_f64()?),
        Value::String(s) => {
            let s = s.trim();
            if let Ok(n) = s.parse::<f64>() {
                return from_num(n);
            }
            if let Ok(t) = DateTime::parse_from_rfc3339(s) {
                return Some(t.with_timezone(tz));
            }
            if let Ok(t) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S") {
                return tz.from_local_datetime(&t).earliest();
            }
            if let Ok(t) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M") {
                return tz.from_local_datetime(&t).earliest();
            }
            let d = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
            tz.from_local_datetime(&d.and_hms_opt(0, 0, 0)?).earliest()
        }
        _ => None,
    }
}

fn time_text<Tz: TimeZone>(v: Option<&Value>, f: &TimeFormat, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let Some(t) = moment(v, &now.timezone()) else {
        return String::new();
    };
    match f {
        TimeFormat::Pattern(p) => {
            use std::fmt::Write;
            let mut out = String::new();
            // names of days and months in the window's language; a bad pattern is
            // refused when the spec is read; never panic here
            let p = crate::lang::current().names(p, &t);
            match write!(out, "{}", t.format(&p)) {
                Ok(()) => out,
                Err(_) => String::new(),
            }
        }
        TimeFormat::Relative => {
            crate::lang::current().relative(t.signed_duration_since(now.clone()).num_seconds())
        }
    }
}

/// a local picture path from an absolute path or a `file://` URL; anything
/// else (a web address, a relative path) gives nothing
fn image_path(v: Option<&Value>) -> String {
    let Some(Value::String(s)) = v else {
        return String::new();
    };
    let s = s.trim();
    let p = match s.strip_prefix("file://") {
        Some(rest) => percent_decode(rest),
        None => s.to_string(),
    };
    if p.starts_with('/') && p.len() < 4096 {
        p
    } else {
        String::new()
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(x) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(x);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::BTreeMap;

    use crate::spec::{Item, TimeFormat};
    use chrono::{TimeZone, Utc};

    fn item(pairs: &[(&str, &str)]) -> FieldKind {
        FieldKind::List(
            pairs
                .iter()
                .map(|(a, b)| {
                    (
                        a.to_string(),
                        Item {
                            path: b.to_string(),
                            time: None,
                            round: false,
                        },
                    )
                })
                .collect(),
        )
    }

    fn now() -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 9, 12, 0, 0).unwrap()
    }

    fn pat(p: &str) -> FieldKind {
        FieldKind::Time(TimeFormat::Pattern(p.into()))
    }

    #[test]
    fn columns_become_rows_and_numbers_lose_their_fraction() {
        let item = |path: &str, round| Item {
            path: path.into(),
            time: None,
            round,
        };
        let kind = FieldKind::List(BTreeMap::from([
            ("hi".to_string(), item("/max", true)),
            ("raw".to_string(), item("/max", false)),
        ]));
        let answer = serde_json::json!({"daily": {"max": [5.2, -0.4], "unit": "C"}});
        let FieldValue::List(rows) = extract(&kind, &answer, "/daily") else {
            panic!("not a list")
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0]["hi"].as_str(), rows[0]["raw"].as_str()),
            ("5", "5.2")
        );
        assert_eq!(rows[1]["hi"], "0");
    }

    #[test]
    fn time_from_ms_seconds_and_rfc3339() {
        let t = |v: Value, k: &FieldKind| extract_in(k, &json!({ "v": v }), "/v", now());
        let ms = now().timestamp_millis() + 90 * 60_000;
        assert_eq!(
            t(json!(ms), &pat("%H:%M")),
            FieldValue::Text("13:30".into())
        );
        assert_eq!(
            t(json!(ms / 1000), &pat("%H:%M")),
            FieldValue::Text("13:30".into())
        );
        assert_eq!(
            t(json!(ms.to_string()), &pat("%H:%M")),
            FieldValue::Text("13:30".into())
        );
        assert_eq!(
            t(json!("2026-12-10T09:05:00Z"), &pat("%a %H:%M")),
            FieldValue::Text("Thu 09:05".into())
        );
        assert_eq!(
            t(json!("2026-12-24"), &pat("%d %b")),
            FieldValue::Text("24 Dec".into())
        );
        assert_eq!(
            t(json!("soon"), &pat("%H:%M")),
            FieldValue::Text(String::new())
        );
        assert_eq!(
            t(json!(null), &pat("%H:%M")),
            FieldValue::Text(String::new())
        );
    }

    #[test]
    fn relative_time() {
        let rel = FieldKind::Time(TimeFormat::Relative);
        let at = |mins: i64| {
            let ms = now().timestamp_millis() + mins * 60_000;
            extract_in(&rel, &json!({ "v": ms }), "/v", now())
        };
        assert_eq!(at(0), FieldValue::Text("now".into()));
        assert_eq!(at(15), FieldValue::Text("in 15 min".into()));
        assert_eq!(at(-5), FieldValue::Text("5 min ago".into()));
        assert_eq!(at(150), FieldValue::Text("in 2 h 30 min".into()));
        assert_eq!(at(-120), FieldValue::Text("2 h ago".into()));
        assert_eq!(at(3 * 24 * 60), FieldValue::Text("in 3 days".into()));
        assert_eq!(at(-24 * 60), FieldValue::Text("1 day ago".into()));
    }

    #[test]
    fn list_item_as_time() {
        let mut k = BTreeMap::new();
        k.insert(
            "title".to_string(),
            Item {
                path: "/summary".into(),
                time: None,
                round: false,
            },
        );
        k.insert(
            "when".to_string(),
            Item {
                path: "/start_ms".into(),
                time: Some(TimeFormat::Pattern("%H:%M".into())),
                round: false,
            },
        );
        let ms = now().timestamp_millis() + 60 * 60_000;
        let v = extract_in(
            &FieldKind::List(k),
            &json!([{"summary": "Dentist", "start_ms": ms}]),
            "",
            now(),
        );
        let FieldValue::List(rows) = v else { panic!() };
        assert_eq!(rows[0]["when"], "13:00");
        assert_eq!(rows[0]["title"], "Dentist");
    }

    #[test]
    fn image_paths() {
        let img = |v: Value| extract_in(&FieldKind::Image, &json!({ "v": v }), "/v", now());
        assert_eq!(
            img(json!("/tmp/a.png")),
            FieldValue::Text("/tmp/a.png".into())
        );
        assert_eq!(
            img(json!("file:///home/u/My%20Music/cover.jpg")),
            FieldValue::Text("/home/u/My Music/cover.jpg".into())
        );
        assert_eq!(
            img(json!("https://x.org/a.png")),
            FieldValue::Text(String::new())
        );
        assert_eq!(
            img(json!("relative/a.png")),
            FieldValue::Text(String::new())
        );
        assert_eq!(img(json!(5)), FieldValue::Text(String::new()));
    }

    #[test]
    fn number_from_weather() {
        let a = json!({"current": {"temperature_2m": 4.2}});
        assert_eq!(
            extract(&FieldKind::Number, &a, "/current/temperature_2m"),
            FieldValue::Number(4.2)
        );
    }

    #[test]
    fn missing_path_is_empty() {
        let a = json!({"x": 1});
        assert_eq!(
            extract(&FieldKind::Text, &a, "/nope"),
            FieldValue::Text(String::new())
        );
        assert_eq!(
            extract(&FieldKind::Number, &a, "/nope"),
            FieldValue::Number(0.0)
        );
        assert_eq!(
            extract(&FieldKind::Bool, &a, "/nope"),
            FieldValue::Bool(false)
        );
        assert_eq!(
            extract(&item(&[("t", "/t")]), &a, "/nope"),
            FieldValue::List(vec![])
        );
        assert_eq!(
            extract(&FieldKind::Number, &json!({"x": [1]}), "/x"),
            FieldValue::Number(0.0)
        );
    }

    #[test]
    fn list_of_events() {
        let a = json!({"events": [
            {"summary": "Call with Ira", "start": "10:00"},
            {"summary": "Dentist", "start": "14:30", "extra": 1}
        ]});
        let v = extract(
            &item(&[("title", "/summary"), ("when", "/start")]),
            &a,
            "/events",
        );
        let row = |t: &str, w: &str| -> BTreeMap<String, String> {
            [("title", t), ("when", w)]
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect()
        };
        assert_eq!(
            v,
            FieldValue::List(vec![row("Call with Ira", "10:00"), row("Dentist", "14:30")])
        );
    }

    #[test]
    fn list_items_stringify_and_fill_missing() {
        let a = json!([{"n": 3, "ok": true}, {"m": null}]);
        let v = extract(&item(&[("n", "/n"), ("ok", "/ok")]), &a, "");
        let FieldValue::List(rows) = v else { panic!() };
        assert_eq!(rows[0]["n"], "3");
        assert_eq!(rows[0]["ok"], "true");
        assert_eq!(rows[1]["n"], "");
    }

    #[test]
    fn list_capped_at_50() {
        let a = json!((0..80).map(|i| json!({"t": i})).collect::<Vec<_>>());
        let FieldValue::List(rows) = extract(&item(&[("t", "/t")]), &a, "") else {
            panic!()
        };
        assert_eq!(rows.len(), 50);
    }

    #[test]
    fn number_given_as_string() {
        assert_eq!(
            extract(&FieldKind::Number, &json!({"v": " 12.5 "}), "/v"),
            FieldValue::Number(12.5)
        );
        assert_eq!(
            extract(&FieldKind::Number, &json!({"v": "abc"}), "/v"),
            FieldValue::Number(0.0)
        );
    }

    #[test]
    fn text_from_number_and_bool() {
        assert_eq!(
            extract(&FieldKind::Text, &json!({"v": 7}), "/v"),
            FieldValue::Text("7".into())
        );
        assert_eq!(
            extract(&FieldKind::Text, &json!({"v": false}), "/v"),
            FieldValue::Text("false".into())
        );
        assert_eq!(
            extract(&FieldKind::Bool, &json!({"v": "true"}), "/v"),
            FieldValue::Bool(true)
        );
    }

    #[test]
    fn long_text_is_cut() {
        let v = extract(&FieldKind::Text, &json!({"v": "я".repeat(3000)}), "/v");
        let FieldValue::Text(t) = v else { panic!() };
        assert_eq!(t.chars().count(), 2000);
    }

    #[test]
    fn value_to_json_round() {
        assert_eq!(FieldValue::Number(1.5).to_json(), json!(1.5));
        assert_eq!(FieldValue::Text("a".into()).to_json(), json!("a"));
        assert_eq!(FieldValue::List(vec![]).to_json(), json!([]));
    }
}
