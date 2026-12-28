//! What the models cost: today, in seven days, in thirty. The `ai` plugin counts
//! it, the `agent` plugin knows what was asked; both on this computer.

use std::time::Duration;

use chrono::{DateTime, Local, NaiveTime, TimeZone};
use serde_json::{json, Value};

use crate::agent_link::AgentLink;

const WAIT: Duration = Duration::from_secs(15);
const TOP: u32 = 5;

/// the first moment of the day `back` days ago
fn day_start(now: DateTime<Local>, back: i64) -> i64 {
    let day = (now - chrono::Duration::days(back)).date_naive();
    // a day may begin later than midnight where the clock is moved
    (0..3)
        .find_map(|h| {
            let t = day.and_time(NaiveTime::from_hms_opt(h, 0, 0)?);
            Local.from_local_datetime(&t).earliest()
        })
        .unwrap_or(now)
        .timestamp_millis()
}

async fn call(link: &AgentLink, action: &str, params: Value) -> Result<Value, String> {
    let raw = link.call_action(action, params).await?;
    serde_json::from_slice(&raw).map_err(|e| format!("unreadable answer: {e}"))
}

async fn period(link: &AgentLink, from_ms: i64) -> Result<Value, String> {
    let mut p = call(
        link,
        "usage_period",
        json!({"from_ms": from_ms, "top": TOP}),
    )
    .await?;
    for g in p["top_goals"].as_array_mut().into_iter().flatten() {
        // a goal that was deleted has no words any more
        let doc = call(link, "goal_get", json!({"id": g["key"]})).await;
        g["text"] = doc.map(|d| said(&d)).unwrap_or_default().into();
    }
    Ok(p)
}

fn said(doc: &Value) -> String {
    let goal = doc["goal"].as_str().or(doc["goal"]["goal"].as_str());
    goal.unwrap_or_default().chars().take(160).collect()
}

/// `{today, week, month}`, each as `usage_period` answers with `text` in `top_goals`
pub async fn get(link: &AgentLink) -> Result<Value, String> {
    let now = Local::now();
    let work = async {
        let (today, week, month) = tokio::join!(
            period(link, day_start(now, 0)),
            period(link, day_start(now, 6)),
            period(link, day_start(now, 29)),
        );
        Ok(json!({"today": today?, "week": week?, "month": month?}))
    };
    tokio::time::timeout(WAIT, work)
        .await
        .unwrap_or_else(|_| Err("the assistant did not answer in time".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_begins_at_midnight_here() {
        let now = Local.with_ymd_and_hms(2026, 12, 28, 17, 5, 0).unwrap();
        let at = |d| {
            Local
                .with_ymd_and_hms(2026, 12, d, 0, 0, 0)
                .unwrap()
                .timestamp_millis()
        };
        assert_eq!(day_start(now, 0), at(28));
        assert_eq!(day_start(now, 6), at(22));
    }

    #[test]
    fn the_words_of_a_goal() {
        assert_eq!(said(&json!({"found": true, "goal": "hi"})), "hi");
        assert_eq!(said(&json!({"found": true, "goal": {"goal": "hi"}})), "hi");
        assert_eq!(said(&json!({"found": false})), "");
    }
}
