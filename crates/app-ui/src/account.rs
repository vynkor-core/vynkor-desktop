//! what the Account card shows, as plain data: no Slint in here.
//!
//! app-core keeps the token and talks to the server; the window asks for the
//! account (`AccountGet`) and gets the balance, the plans and the code while
//! the browser sign-in waits. Errors come from app-core in English and are
//! looked up in the catalog like any other text.

use ipc_local::{Request, Response};
use serde_json::Value;

use crate::i18n::{tr, trf, trn};

/// signed out, waiting for the browser, or signed in
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Out,
    Linking,
    In,
}

impl Stage {
    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Out => "out",
            Stage::Linking => "linking",
            Stage::In => "in",
        }
    }
}

/// everything the card shows, in words
#[derive(Debug, Clone, PartialEq)]
pub struct AccountView {
    pub configured: bool,
    pub stage: Stage,
    pub email: String,
    pub code: String,
    pub verification_url: String,
    pub credits: String,
    pub answers: String,
    pub plan: String,
    /// plan credits left of the plan's, 0..=1
    pub plan_fraction: f32,
    pub usage: String,
    /// why calls are refused, when they are
    pub blocked: String,
    /// the credits are about to run out (and calls still go through)
    pub low: String,
    pub hosted_status: String,
    pub hosted_size: String,
    pub hosted_running: bool,
}

/// the hosted server's state in words
pub fn server_state(server: &Value) -> String {
    match server["state"].as_str() {
        Some("running") => tr("Running"),
        Some("stopped") => tr("Stopped"),
        _ => tr("Status unknown"),
    }
}

/// fewer answers left than this: the card warns
pub const LOW_ANSWERS: i64 = 25;

/// `27 180`, with a narrow no-break space between thousands
pub fn group(n: i64) -> String {
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('\u{202f}');
        }
        out.push(c);
    }
    if n < 0 {
        format!("−{out}")
    } else {
        out
    }
}

/// `11.01.2027` (UTC) from unix seconds
pub fn date(unix: i64) -> String {
    let days = unix.div_euclid(86_400);
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{d:02}.{m:02}.{y}")
}

fn answers(n: i64) -> String {
    let n = n.max(0) as u64;
    trn("≈ {n} answer", "≈ {n} answers", n).replace(&n.to_string(), &group(n as i64))
}

/// one day's column on the usage chart
#[derive(Debug, Clone, PartialEq)]
pub struct UsageBar {
    /// day of the month
    pub label: String,
    /// of the busiest day, 0..=1
    pub fraction: f32,
    /// `12.12: 40 requests, 320 credits`
    pub tip: String,
    pub today: bool,
}

/// one of the latest requests
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRow {
    pub when: String,
    pub device: String,
    /// `5 425 in · 3 250 cached · 525 out`
    pub tokens: String,
    pub credits: String,
}

/// the Usage card
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UsageView {
    pub bars: Vec<UsageBar>,
    /// `(value, label)`: requests, tokens in, from the cache, out, credits
    pub totals: Vec<(String, String)>,
    pub rows: Vec<UsageRow>,
    /// nothing was asked yet in these days
    pub empty: bool,
}

/// the days the Usage card shows
pub const USAGE_DAYS: u32 = 14;

fn local(at: i64) -> chrono::DateTime<chrono::Local> {
    chrono::DateTime::from_timestamp(at, 0)
        .unwrap_or_default()
        .with_timezone(&chrono::Local)
}

/// the request for the Usage card, for this computer's time zone
pub fn usage_request() -> Request {
    use chrono::Offset;
    let tz = chrono::Local::now().offset().fix().local_minus_utc() / 60;
    Request::AccountUsage {
        days: USAGE_DAYS,
        tz,
    }
}

/// the server's `/api/usage` in words; `now` decides what «today» is
pub fn usage_view(u: &Value, now: i64) -> UsageView {
    use chrono::Datelike;
    let i = |v: &Value| v.as_i64().unwrap_or(0);
    let days = u["days"].as_array().cloned().unwrap_or_default();
    let top = days
        .iter()
        .map(|d| i(&d["credits"]))
        .max()
        .unwrap_or(0)
        .max(1);
    let today = local(now).date_naive();
    let bars = days
        .iter()
        .map(|d| {
            // the day starts at local midnight: noon is safely inside it
            let t = local(i(&d["day"]) + 12 * 3600);
            let calls = i(&d["calls"]).max(0) as u64;
            UsageBar {
                label: t.day().to_string(),
                fraction: i(&d["credits"]).max(0) as f32 / top as f32,
                tip: trf(
                    "{}: {}, {} credits",
                    &[
                        &t.format("%d.%m"),
                        &trn("{n} request", "{n} requests", calls)
                            .replace(&calls.to_string(), &group(calls as i64)),
                        &group(i(&d["credits"])),
                    ],
                ),
                today: t.date_naive() == today,
            }
        })
        .collect();
    let t = &u["total"];
    let input = i(&t["input_tokens"]);
    let cached = i(&t["cached_tokens"]);
    let totals = vec![
        (group(i(&t["calls"])), tr("requests")),
        (group(input), tr("tokens in")),
        (
            if input > 0 {
                format!("{}%", cached * 100 / input)
            } else {
                "—".into()
            },
            tr("of them from the cache"),
        ),
        (group(i(&t["output_tokens"])), tr("tokens out")),
        (group(i(&t["credits"])), tr("credits spent")),
    ];
    let rows = u["recent"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .take(10)
        .map(|c| {
            let at = local(i(&c["at"]));
            UsageRow {
                when: if at.date_naive() == today {
                    at.format("%H:%M").to_string()
                } else {
                    at.format("%d.%m %H:%M").to_string()
                },
                device: c["device"].as_str().unwrap_or_default().to_string(),
                tokens: trf(
                    "{} in · {} cached · {} out",
                    &[
                        &group(i(&c["input_tokens"])),
                        &group(i(&c["cached_tokens"])),
                        &group(i(&c["output_tokens"])),
                    ],
                ),
                credits: group(i(&c["credits"])),
            }
        })
        .collect::<Vec<_>>();
    UsageView {
        empty: rows.is_empty(),
        bars,
        totals,
        rows,
    }
}

#[derive(Debug, Default)]
pub struct AccountModel {
    data: Option<Value>,
    /// the last `/api/usage`
    usage: Option<Value>,
    /// a request is on its way
    pub busy: bool,
    /// what the last action said went wrong
    pub error: String,
    /// a short confirmation (Vynkor AI is on)
    pub notice: String,
    pub connecting: bool,
    pub connection_error: String,
    pub connected: bool,
}

/// which account request an answer belongs to
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountOp {
    /// get, sign in, cancel, sign out: all answer with the account
    Show,
    Open,
    Usage,
    UseAi,
    Connect,
}

impl AccountModel {
    pub fn apply(&mut self, op: AccountOp, resp: &Response) {
        if op == AccountOp::Connect {
            self.connecting = false;
            self.connected = matches!(resp, Response::Ok { .. });
            self.connection_error = match resp {
                Response::Error { message } => tr(message),
                Response::Ok { .. } => String::new(),
                _ => tr("The app gave an unexpected answer"),
            };
            return;
        }
        // the usage is fetched on its own: it never ends another request's wait
        if op != AccountOp::Usage {
            self.busy = false;
        }
        match (op, resp) {
            (AccountOp::Usage, Response::Account { data }) => self.usage = Some(data.clone()),
            // the card stays as it was; the next refresh tries again
            (AccountOp::Usage, Response::Error { .. }) => {}
            (_, Response::Account { data }) => {
                if data["signed_in"] != true {
                    self.usage = None;
                    self.connected = false;
                    self.connection_error.clear();
                }
                self.data = Some(data.clone());
                self.error = tr(data["error"].as_str().unwrap_or_default());
            }
            (AccountOp::UseAi, Response::Ok { .. }) => {
                self.error.clear();
                self.notice = tr("The assistant now uses Vynkor AI. Restart Vynkor to apply.");
            }
            (_, Response::Error { message }) => self.error = tr(message),
            _ => {}
        }
    }

    /// a request from the card; `busy` until it answers
    pub fn request(&mut self, req: Request) -> Request {
        self.busy = true;
        self.notice.clear();
        req
    }

    pub fn usage(&self, now: i64) -> Option<UsageView> {
        self.usage.as_ref().map(|u| usage_view(u, now))
    }

    /// waiting for the browser: ask often
    pub fn linking(&self) -> bool {
        self.stage() == Stage::Linking
    }

    /// Polling only needs the sign-in state, not the formatted balance and plan.
    pub fn stage(&self) -> Stage {
        let d = self.data.as_ref().unwrap_or(&Value::Null);
        if d["signed_in"].as_bool() == Some(true) {
            Stage::In
        } else if d["linking"].is_object() {
            Stage::Linking
        } else {
            Stage::Out
        }
    }

    pub fn view(&self) -> AccountView {
        let empty = Value::Null;
        let d = self.data.as_ref().unwrap_or(&empty);
        let me = &d["me"];
        let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
        let i = |v: &Value| v.as_i64().unwrap_or(0);
        let left = i(&me["plan_credits"]);
        let total = i(&me["plan_credits_total"]).max(1);
        let plan = match (
            s(&me["plan_title"]),
            me["period_end"].as_i64(),
            me["active"].as_bool(),
        ) {
            (t, _, _) if t.is_empty() => String::new(),
            (t, Some(end), Some(true)) => trf("{} until {}", &[&t, &date(end)]),
            (t, Some(_), _) => trf("{} has ended", &[&t]),
            (t, None, _) => t,
        };
        let usage = &me["period_usage"];
        let hosting = &me["hosting"];
        let hosted = &hosting["server"];
        let included = &hosting["included"];
        let hosted_running = hosted["state"] == "running";
        let hosted_status = match hosted["state"].as_str() {
            Some(_) => server_state(hosted),
            None if included.is_object() => tr("Ready to create"),
            None if hosting.is_object() => tr("Your plan does not include a server"),
            None => String::new(),
        };
        let size = if hosted.is_object() {
            &hosted["size"]
        } else {
            included
        };
        let hosted_size = match (
            size["memory_mb"].as_i64(),
            size["cpu_percent"].as_i64(),
            size["disk_mb"].as_i64(),
        ) {
            (Some(memory), Some(cpu), Some(disk)) => trf(
                "{} MB RAM · {}% CPU · {} MB disk",
                &[&group(memory), &group(cpu), &group(disk)],
            ),
            _ => String::new(),
        };
        AccountView {
            configured: d["configured"].as_bool() == Some(true),
            stage: self.stage(),
            email: s(&d["email"]),
            code: s(&d["linking"]["code"]),
            verification_url: s(&d["linking"]["url"]),
            credits: group(i(&me["credits"]).max(0)),
            answers: answers(i(&me["answers_left"])),
            plan,
            plan_fraction: (left.max(0) as f32 / total as f32).clamp(0.0, 1.0),
            hosted_running,
            hosted_status,
            hosted_size,
            usage: if me.is_object() {
                let calls = i(&usage["calls"]).max(0) as u64;
                let tokens = i(&usage["input_tokens"]) + i(&usage["output_tokens"]);
                trf(
                    "This period: {}, {} tokens, {} credits",
                    &[
                        &trn("{n} request", "{n} requests", calls)
                            .replace(&calls.to_string(), &group(calls as i64)),
                        &group(tokens),
                        &group(i(&usage["credits"])),
                    ],
                )
            } else {
                String::new()
            },
            blocked: me["blocked"].as_str().map(tr).unwrap_or_default(),
            low: match me["answers_left"].as_i64() {
                Some(n) if me["blocked"].is_null() && n < LOW_ANSWERS => trf(
                    "Credits are running out: {} left. Buy more on the site.",
                    &[&answers(n)],
                ),
                _ => String::new(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn me() -> Value {
        json!({
            "configured": true, "server": "https://cloud", "signed_in": true, "email": "a@b.c",
            "linking": null, "error": "",
            "me": {
                "plan": "basic", "plan_title": "Basic", "active": true, "period_end": 1_799_625_600,
                "plan_credits": 17180, "plan_credits_total": 17500, "wallet_credits": 10000,
                "credits": 27180, "answers_left": 6795, "blocked": null,
                "period_usage": {"calls": 40, "input_tokens": 168000, "output_tokens": 14000, "credits": 320},
            }
        })
    }

    #[test]
    fn shows_the_balance_and_the_plan() {
        let mut m = AccountModel::default();
        m.apply(AccountOp::Show, &Response::Account { data: me() });
        let v = m.view();
        assert_eq!(v.stage, Stage::In);
        assert_eq!(v.credits, "27\u{202f}180");
        assert_eq!(v.answers, "≈ 6\u{202f}795 answers");
        assert_eq!(v.plan, "Basic until 11.01.2027");
        assert!((v.plan_fraction - 17180.0 / 17500.0).abs() < 1e-4);
        assert_eq!(
            v.usage,
            "This period: 40 requests, 182\u{202f}000 tokens, 320 credits"
        );
    }

    #[test]
    fn warns_when_the_credits_run_low() {
        let mut m = AccountModel::default();
        m.apply(AccountOp::Show, &Response::Account { data: me() });
        assert!(m.view().low.is_empty());
        let mut d = me();
        d["me"]["answers_left"] = json!(LOW_ANSWERS - 1);
        m.apply(AccountOp::Show, &Response::Account { data: d });
        assert_eq!(
            m.view().low,
            "Credits are running out: ≈ 24 answers left. Buy more on the site."
        );
    }

    #[test]
    fn signed_in_takes_priority_over_a_stale_link() {
        let mut m = AccountModel::default();
        m.apply(
            AccountOp::Show,
            &Response::Account {
                data: json!({"signed_in": true, "linking": {"code":"old"}}),
            },
        );
        assert_eq!(m.stage(), Stage::In);
        assert!(!m.linking());
        assert_eq!(m.stage(), m.view().stage);
    }

    #[test]
    fn linking_signed_out_and_errors() {
        let mut m = AccountModel::default();
        assert_eq!(m.view().stage, Stage::Out);
        assert!(!m.view().configured);
        let req = m.request(Request::AccountSignIn);
        assert_eq!(req, Request::AccountSignIn);
        assert!(m.busy);
        m.apply(
            AccountOp::Show,
            &Response::Account {
                data: json!({"configured": true, "signed_in": false, "linking": {"code": "ABCD-EFGH", "url": "u"}, "me": null}),
            },
        );
        assert!(!m.busy);
        assert!(m.linking());
        assert_eq!(m.view().code, "ABCD-EFGH");
        m.apply(
            AccountOp::Open,
            &Response::Error {
                message: "Sign in first".into(),
            },
        );
        assert_eq!(m.error, "Sign in first");
        m.apply(
            AccountOp::UseAi,
            &Response::Ok {
                message: "ok".into(),
            },
        );
        assert!(m.notice.contains("Vynkor AI"));
    }

    #[test]
    fn an_ended_plan_and_numbers() {
        let mut d = me();
        d["me"]["active"] = json!(false);
        d["me"]["blocked"] = json!("Your plan has ended. Buy a plan or credits to go on.");
        let mut m = AccountModel::default();
        m.apply(AccountOp::Show, &Response::Account { data: d });
        assert_eq!(m.view().plan, "Basic has ended");
        assert!(!m.view().blocked.is_empty());
        // blocked says it already: no second warning
        assert!(m.view().low.is_empty());
        assert_eq!(group(-1234), "−1\u{202f}234");
        assert_eq!(group(999), "999");
        assert_eq!(date(0), "01.01.1970");
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_chart_the_totals_and_the_latest() {
        let now = chrono::Local::now().timestamp();
        let midnight = chrono::Local::now()
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_local_timezone(chrono::Local)
            .unwrap()
            .timestamp();
        let u = json!({
            "days": [
                {"day": midnight - 86_400, "calls": 3, "credits": 10},
                {"day": midnight, "calls": 40, "credits": 40}
            ],
            "total": {"calls": 43, "input_tokens": 200_000, "cached_tokens": 150_000, "output_tokens": 9000, "credits": 50},
            "recent": [{"at": now, "device": "Laptop", "input_tokens": 5425, "cached_tokens": 3250, "output_tokens": 525, "credits": 9}]
        });
        let v = usage_view(&u, now);
        assert_eq!(v.bars.len(), 2);
        assert!((v.bars[0].fraction - 0.25).abs() < 1e-6);
        assert!(v.bars[1].today && !v.bars[0].today);
        assert!(
            v.bars[1].tip.ends_with(": 40 requests, 40 credits"),
            "{}",
            v.bars[1].tip
        );
        assert_eq!(v.totals[0], ("43".into(), "requests".into()));
        assert_eq!(v.totals[2].0, "75%");
        assert_eq!(
            v.rows[0].tokens,
            "5\u{202f}425 in · 3\u{202f}250 cached · 525 out"
        );
        assert_eq!(v.rows[0].when.len(), 5);
        assert!(!v.empty);
        assert!(usage_view(&json!({}), now).empty);
    }

    #[test]
    fn a_usage_error_keeps_the_card() {
        let mut m = AccountModel::default();
        m.apply(
            AccountOp::Usage,
            &Response::Account {
                data: json!({"recent": []}),
            },
        );
        m.apply(
            AccountOp::Usage,
            &Response::Error {
                message: "x".into(),
            },
        );
        assert!(m.usage(0).is_some());
        assert!(m.error.is_empty());
    }
}

#[cfg(test)]
mod ru_tests {
    use super::*;

    #[test]
    fn russian_counts_are_grouped() {
        crate::i18n::set(crate::i18n::Lang::Ru);
        assert_eq!(answers(5795), "≈ 5\u{202f}795 ответов");
        assert_eq!(answers(4375), "≈ 4\u{202f}375 ответов");
        crate::i18n::set(crate::i18n::Lang::En);
    }
}
