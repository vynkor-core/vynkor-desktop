//! The page «Spending» of the settings: the app's answer (`Response::Spending`)
//! in words. No Slint in here.

use serde_json::Value;

use crate::i18n::{tr, trf};

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub label: String,
    pub value: String,
    /// its part of the largest one, 0–1
    pub part: f32,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Shown {
    /// today, seven days, thirty days
    pub totals: Vec<String>,
    /// tokens and requests of the chosen period
    pub summary: String,
    pub purposes: Vec<Line>,
    pub goals: Vec<Line>,
    /// some requests have no known price
    pub unpriced: i64,
}

#[derive(Debug, Default)]
pub struct SpendingModel {
    data: Option<Value>,
    pub error: String,
    pub period: usize,
}

const PERIODS: [&str; 3] = ["today", "week", "month"];

/// "$0.019"; small sums need more digits, or everything would be $0.00
pub fn money(usd: f64) -> String {
    match usd {
        x if x <= 0.0 => "$0".into(),
        x if x < 0.0001 => "< $0.0001".into(),
        x if x < 0.01 => format!("${x:.4}"),
        x if x < 1.0 => format!("${x:.3}"),
        x => format!("${x:.2}"),
    }
}

/// "370k", "1.2M"
fn short(n: i64) -> String {
    match n {
        n if n >= 1_000_000 => trf("{}M", &[&format!("{:.1}", n as f64 / 1e6)]),
        n if n >= 1000 => trf("{}k", &[&((n + 500) / 1000)]),
        n => n.to_string(),
    }
}

fn purpose(key: &str) -> String {
    match key {
        "goal_step" => tr("Requests to the assistant"),
        "small_talk" => tr("Greetings and small talk"),
        "memory_extract" => tr("Remembering from conversations"),
        "goal_query" | "chat_turn_index" | "vector-db" => tr("Searching the memory and past chats"),
        other => other.to_string(),
    }
}

impl SpendingModel {
    pub fn apply(&mut self, resp: &ipc_local::Response) {
        match resp {
            ipc_local::Response::Spending { data } => {
                self.data = Some(data.clone());
                self.error.clear();
            }
            ipc_local::Response::Error { message } => {
                let old = ["usage_period", "unknown action", "not found"];
                self.error = if old.iter().any(|o| message.contains(o)) {
                    tr("The AI plugin is too old to count this. Update it in the Store.")
                } else {
                    trf("The assistant did not answer: {}", &[message])
                }
            }
            _ => {}
        }
    }

    pub fn shown(&self) -> Option<Shown> {
        let data = self.data.as_ref()?;
        let cost = |v: &Value| v["cost_usd"].as_f64().unwrap_or(0.0);
        let now = &data[PERIODS[self.period.min(2)]];
        let total = &now["total"];
        let n = |k: &str| total[k].as_i64().unwrap_or(0);
        let list = |key: &str| now[key].as_array().cloned().unwrap_or_default();

        // several names may mean the same thing to a person
        let mut purposes: Vec<(String, f64, i64)> = Vec::new();
        for p in list("by_purpose") {
            let label = purpose(p["key"].as_str().unwrap_or_default());
            let (c, r) = (cost(&p), p["requests"].as_i64().unwrap_or(0));
            match purposes.iter_mut().find(|(l, ..)| *l == label) {
                Some(old) => {
                    old.1 += c;
                    old.2 += r;
                }
                None => purposes.push((label, c, r)),
            }
        }
        let most = purposes.iter().map(|p| p.1).fold(0.0, f64::max);
        let part = |c: f64, most: f64| if most > 0.0 { (c / most) as f32 } else { 0.0 };
        let purposes = purposes
            .into_iter()
            .map(|(label, c, r)| Line {
                label: format!("{label} · {r}"),
                value: if c > 0.0 { money(c) } else { "—".into() },
                part: part(c, most),
            })
            .collect();
        let top = list("top_goals");
        let most = top.iter().map(cost).fold(0.0, f64::max);
        let goals = top
            .iter()
            .map(|g| Line {
                label: match g["text"].as_str().unwrap_or_default() {
                    "" => tr("A deleted conversation"),
                    t => t.split_whitespace().collect::<Vec<_>>().join(" "),
                },
                value: money(cost(g)),
                part: part(cost(g), most),
            })
            .collect();
        let input = n("input_tokens");
        let cached = if input > 0 {
            n("cached_input_tokens") * 100 / input
        } else {
            0
        };
        Some(Shown {
            totals: PERIODS
                .iter()
                .map(|p| money(cost(&data[p]["total"])))
                .collect(),
            summary: trf(
                "{} requests. Read {} tokens, {}% of them from the cache, wrote {}.",
                &[
                    &n("requests"),
                    &short(input),
                    &cached,
                    &short(n("output_tokens")),
                ],
            ),
            purposes,
            goals,
            unpriced: n("unpriced_requests"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ipc_local::Response;
    use serde_json::json;

    #[test]
    fn small_sums_are_not_rounded_away() {
        for (usd, text) in [
            (0.0, "$0"),
            (0.00002, "< $0.0001"),
            (0.0035, "$0.0035"),
            (0.0191, "$0.019"),
            (1.234, "$1.23"),
        ] {
            assert_eq!(money(usd), text);
        }
    }

    #[test]
    fn what_was_spent_and_on_what() {
        let sum = |c: f64, r: i64| {
            json!({"requests": r, "unpriced_requests": 2, "cost_usd": c,
            "input_tokens": 370_000, "cached_input_tokens": 185_000, "output_tokens": 900})
        };
        let mut today = json!({"total": sum(0.019, 34)});
        today["by_purpose"] = json!([
            {"key": "goal_step", "cost_usd": 0.019, "requests": 30},
            {"key": "goal_query", "cost_usd": 0.0, "requests": 3},
            {"key": "chat_turn_index", "cost_usd": 0.0, "requests": 1}
        ]);
        today["top_goals"] = json!([
            {"key": "7", "cost_usd": 0.01, "text": "Weather\nplease"},
            {"key": "8", "cost_usd": 0.005, "text": ""}
        ]);
        let week = json!({"total": sum(0.5, 1), "by_purpose": [], "top_goals": []});
        let mut m = SpendingModel::default();
        assert_eq!(m.shown(), None);
        m.apply(&Response::Spending {
            data: json!({"today": today, "week": week, "month": week}),
        });
        let s = m.shown().unwrap();
        assert_eq!(s.totals, ["$0.019", "$0.500", "$0.500"]);
        assert!(s.summary.contains("370k") && s.summary.contains("50%"));
        assert_eq!(s.purposes.len(), 2);
        assert!(s.purposes[1].label.ends_with("· 4"));
        assert_eq!(s.goals[0].label, "Weather please");
        assert_eq!((s.goals[1].part, s.unpriced), (0.5, 2));
        m.period = 1;
        assert!(m.shown().unwrap().goals.is_empty());
        // a failure keeps what was shown
        m.apply(&Response::Error {
            message: "unknown action: usage_period".into(),
        });
        assert!(m.error.contains("Store") && m.shown().is_some());
    }
}
