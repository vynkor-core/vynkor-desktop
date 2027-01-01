//! Keeps free blocks fed: calls each block's source actions as often as its
//! spec says (one call for sources shared between blocks), backs off when a
//! plugin fails, and turns the answers into the block's inputs. Also runs the
//! one kind of block button that needs the kernel: an allowed plugin action.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use blocks::{BlockSpec, Button, FieldValue};
use serde_json::{json, Map, Value};
use theme::look_change::Files;

const BACKOFF_FIRST: Duration = Duration::from_secs(60);
const BACKOFF_MAX: Duration = Duration::from_secs(30 * 60);
/// after a start the widgets ask before the plugins are up: asked again this often,
const STARTING_EVERY: Duration = Duration::from_secs(2);
/// this many times, before it counts as a failure
const STARTING_TRIES: u32 = 30;
/// a plugin that has not answered by then counts as failed
pub const CALL_TIMEOUT: Duration = Duration::from_secs(20);
/// a forced refresh calls a source at most this often
const FORCE_GAP: Duration = Duration::from_secs(30);
/// a live source is asked this often, whatever the widget says
pub const LIVE_EVERY: Duration = Duration::from_secs(3);

/// what is playing changes at any moment, and asking the players costs next to nothing
fn live(action: &str) -> bool {
    action == "media_status"
}

/// «nothing plays» is how things are, not a failure. The plugin reports it as an error
/// when there is no player, or several that all stand still
fn silence(action: &str, error: &str) -> bool {
    live(action)
        && (error.contains("ERR_MEDIA_NO_PLAYERS")
            || error.contains("no player is playing or paused"))
}

/// nobody to answer yet, rather than a bad answer. Also what a plugin says whose own
/// helper (`network` for the weather) is not up
fn not_up(error: &str) -> bool {
    error.contains("action not found") || error.starts_with("kernel link ")
}

/// what the kernel says when the caller has no right to an action
fn refused(error: &str) -> bool {
    error == "permission denied"
}

/// one plugin call a block source needs
#[derive(Debug, Clone, PartialEq)]
pub struct SourceCall {
    pub action: String,
    pub params: Value,
}

impl SourceCall {
    fn key(&self) -> (String, String) {
        (self.action.clone(), self.params.to_string())
    }
}

#[derive(Default)]
struct SourceState {
    every: Duration,
    /// when to call next; `None` while a call is out
    next: Option<Instant>,
    fails: u32,
    /// how many times in a row nobody was there to answer
    absent: u32,
    /// when the last call went out
    last_call: Option<Instant>,
    good: Option<Value>,
    error: Option<String>,
    answered: bool,
}

fn pace(action: &str, every: Duration) -> Duration {
    if live(action) {
        every.min(LIVE_EVERY)
    } else {
        every
    }
}

/// whether a block may have its data
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Access {
    #[default]
    Open,
    /// it was not asked for: the person has to allow this widget first
    Ask,
    /// the kernel refused every request
    Refused,
}

impl Access {
    /// as the window gets it
    pub fn name(self) -> &'static str {
        match self {
            Access::Open => "",
            Access::Ask => "ask",
            Access::Refused => "refused",
        }
    }
}

/// what a block shows right now
#[derive(Debug, Clone, PartialEq)]
pub struct BlockInputs {
    pub values: Value,
    pub error: String,
    pub loading: bool,
    /// the plugin it needs, when none of its plugins is installed
    pub missing: String,
    pub access: Access,
}

#[derive(Default)]
pub struct Poller {
    sources: HashMap<(String, String), SourceState>,
}

impl Poller {
    /// the calls to make now; each is out until `record`ed. Sources no block
    /// uses any more are forgotten.
    pub fn due(&mut self, now: Instant, blocks: &[blocks::Block]) -> Vec<SourceCall> {
        let mut wanted: HashMap<(String, String), (SourceCall, Duration)> = HashMap::new();
        for b in blocks {
            for s in b.spec.sources.values() {
                let call = SourceCall {
                    action: s.action.clone(),
                    params: s.params.clone(),
                };
                wanted
                    .entry(call.key())
                    .and_modify(|(_, every)| *every = (*every).min(s.every))
                    .or_insert((call, s.every));
            }
        }
        self.sources.retain(|k, _| wanted.contains_key(k));
        let mut out = Vec::new();
        for (key, (call, every)) in wanted {
            let st = self.sources.entry(key).or_insert_with(|| SourceState {
                next: Some(now),
                ..SourceState::default()
            });
            st.every = every;
            if st.next.is_some_and(|n| n <= now) {
                st.next = None;
                st.last_call = Some(now);
                out.push(call);
            }
        }
        out
    }

    /// make the sources of `spec` (all when `None`) due now, skipping their
    /// wait and backoff; a source called less than 30 s ago or still out is
    /// left alone. Gives how many were made due.
    pub fn force(&mut self, now: Instant, spec: Option<&BlockSpec>) -> usize {
        let keys: Option<Vec<(String, String)>> = spec.map(|s| {
            s.sources
                .values()
                .map(|src| {
                    SourceCall {
                        action: src.action.clone(),
                        params: src.params.clone(),
                    }
                    .key()
                })
                .collect()
        });
        let mut n = 0;
        for (key, st) in &mut self.sources {
            if keys.as_ref().is_some_and(|k| !k.contains(key)) || st.next.is_none() {
                continue;
            }
            if !live(&key.0)
                && st
                    .last_call
                    .is_some_and(|l| now.duration_since(l) < FORCE_GAP)
            {
                continue;
            }
            st.next = Some(now);
            n += 1;
        }
        n
    }

    /// the answer to a call from `due`
    pub fn record(&mut self, call: &SourceCall, now: Instant, answer: Result<Value, String>) {
        let Some(st) = self.sources.get_mut(&call.key()) else {
            return;
        };
        let answer = answer.and_then(|v| {
            let len = v.to_string().len();
            if len > blocks::MAX_ANSWER {
                Err(format!("answer too long ({len} bytes)"))
            } else {
                Ok(v)
            }
        });
        let answer = match answer {
            Err(e) if silence(&call.action, &e) => Ok(json!({})),
            other => other,
        };
        if let Err(e) = &answer {
            if !live(&call.action) && not_up(e) && st.absent < STARTING_TRIES {
                st.absent += 1;
                st.next = Some(now + STARTING_EVERY);
                return;
            }
        }
        st.answered = true;
        match answer {
            Ok(v) => {
                st.absent = 0;
                st.good = Some(v);
                st.error = None;
                st.fails = 0;
                st.next = Some(now + pace(&call.action, st.every));
            }
            Err(e) => {
                st.error = Some(e);
                st.fails += 1;
                // a player just closed or started: no reason to look away for long
                let backoff = if live(&call.action) {
                    st.every
                } else {
                    BACKOFF_FIRST
                        .saturating_mul(1 << (st.fails - 1).min(10))
                        .min(BACKOFF_MAX)
                };
                st.next = Some(now + backoff);
            }
        }
    }

    /// when to ask again a plugin that was not up yet
    pub fn starting(&self) -> Option<Instant> {
        self.sources
            .values()
            .filter(|st| (1..STARTING_TRIES).contains(&st.absent))
            .filter_map(|st| st.next)
            .min()
    }

    /// is there anything to ask every few seconds
    pub fn has_live(&self) -> bool {
        self.sources.keys().any(|(a, _)| live(a))
    }

    /// a button changed what plays: look at it now
    pub fn hurry_live(&mut self, now: Instant) {
        for ((action, _), st) in &mut self.sources {
            if live(action) && st.next.is_some() {
                st.next = Some(now);
            }
        }
    }

    /// the last good answer seen from `action`, for `block_sources`
    pub fn sample(&self, action: &str) -> Option<Value> {
        self.sources
            .iter()
            .filter(|((a, _), _)| a == action)
            .find_map(|(_, st)| st.good.clone())
    }

    /// the player block `spec` shows now: its buttons are meant for that one, also
    /// when several play
    pub fn shown_player(&self, spec: &BlockSpec) -> Option<String> {
        spec.sources.values().find_map(|src| {
            let call = SourceCall {
                action: src.action.clone(),
                params: src.params.clone(),
            };
            let good = self.sources.get(&call.key())?.good.as_ref()?;
            Some(
                good["player"]
                    .as_str()
                    .filter(|_| live(&src.action))?
                    .into(),
            )
        })
    }

    /// the block's inputs from the answers so far
    pub fn values(&self, spec: &BlockSpec) -> BlockInputs {
        let empty = json!({});
        let mut values = Map::new();
        let mut errors = Vec::new();
        let mut loading = false;
        let mut refusals = 0;
        for src in spec.sources.values() {
            let call = SourceCall {
                action: src.action.clone(),
                params: src.params.clone(),
            };
            match self.sources.get(&call.key()) {
                Some(st) if st.answered => {
                    if let Some(e) = &st.error {
                        refusals += usize::from(refused(e));
                        errors.push(format!("{}: {e}", src.action));
                    }
                }
                _ => loading = true,
            }
        }
        for (name, field) in &spec.fields {
            let src = &spec.sources[&field.from];
            let call = SourceCall {
                action: src.action.clone(),
                params: src.params.clone(),
            };
            let answer = self
                .sources
                .get(&call.key())
                .and_then(|st| st.good.as_ref())
                .unwrap_or(&empty);
            let v: FieldValue = blocks::extract(&field.kind, answer, &field.path);
            values.insert(name.clone(), v.to_json());
        }
        BlockInputs {
            values: Value::Object(values),
            error: errors.join("; "),
            loading,
            missing: String::new(),
            // a block with some of its data still shows that
            access: if refusals > 0 && refusals == spec.sources.len() {
                Access::Refused
            } else {
                Access::Open
            },
        }
    }
}

/// the plugin block `spec` waits for; a block with some of its plugins still shows those
fn missing(spec: &BlockSpec, installed: &std::collections::HashSet<String>) -> String {
    let needs = spec.plugins();
    if needs.iter().any(|p| installed.contains(*p)) {
        return String::new();
    }
    needs.first().map(|p| p.to_string()).unwrap_or_default()
}

/// `fut`, or an error when it takes longer than [`CALL_TIMEOUT`]
pub async fn within<T>(
    fut: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    match tokio::time::timeout(CALL_TIMEOUT, fut).await {
        Ok(r) => r,
        Err(_) => Err(format!("did not answer in {} s", CALL_TIMEOUT.as_secs())),
    }
}

/// asks the poller to fetch now: from the assistant, a block's refresh
/// button, the CLI or SIGUSR1
#[derive(Clone)]
pub struct Refresher {
    pub poller: std::sync::Arc<std::sync::Mutex<Poller>>,
    pub wake: std::sync::Arc<tokio::sync::Notify>,
    pub files: Files,
}

impl Refresher {
    pub fn new(files: Files) -> Refresher {
        Refresher {
            poller: Default::default(),
            wake: Default::default(),
            files,
        }
    }

    /// refresh block `id`, or every block; gives how many sources go out
    pub fn refresh(&self, id: Option<&str>) -> Result<usize, String> {
        let spec = match id {
            Some(id) => Some(blocks::store::get(&self.files, id)?.spec),
            None => None,
        };
        let n = self
            .poller
            .lock()
            .map_err(|_| "the poller is broken".to_string())?
            .force(Instant::now(), spec.as_ref());
        self.wake.notify_one();
        Ok(n)
    }

    /// after a button that runs a plugin action
    pub fn pressed(&self) {
        if let Ok(mut p) = self.poller.lock() {
            p.hurry_live(Instant::now());
        }
        self.wake.notify_one();
    }
}

/// the plugin action behind block `id`'s button, if it is one a block may run
pub fn press_action(files: &Files, id: &str, button: &str) -> Result<String, String> {
    let b = blocks::store::get(files, id)?;
    match b.spec.buttons.get(button) {
        Some(Button::Action(a)) if blocks::BUTTON_ACTIONS.contains(&a.as_str()) => Ok(a.clone()),
        Some(Button::Action(a)) => Err(format!("{a} is not allowed for a block button")),
        Some(_) => Err(format!("button {button:?} is handled by the window")),
        None => Err(format!("block {id:?} has no button {button:?}")),
    }
}

/// run block `id`'s action button through the kernel
pub async fn press(
    link: &crate::agent_link::AgentLink,
    files: &Files,
    poller: &std::sync::Mutex<Poller>,
    id: &str,
    button: &str,
) -> Result<(), String> {
    let action = press_action(files, id, button)?;
    let spec = blocks::store::get(files, id)?.spec;
    let player = poller.lock().ok().and_then(|p| p.shown_player(&spec));
    let params = match player {
        Some(p) if action.starts_with("media_") => json!({ "player": p }),
        _ => json!({}),
    };
    within(link.call_action(&action, params)).await.map(|_| ())
}

/// one round: call what is due, then the inputs of every block; `installed`: the ids of
/// the plugins here, None when that is not known
pub async fn tick(
    poller: &std::sync::Mutex<Poller>,
    link: &crate::agent_link::AgentLink,
    files: &Files,
    installed: Option<&std::collections::HashSet<String>>,
) -> Vec<(String, BlockInputs)> {
    let blocks: Vec<blocks::Block> = blocks::store::list(files)
        .into_iter()
        .filter_map(Result::ok)
        .collect();
    let catalog = blocks::Catalog::load(files);
    let (waiting, open): (Vec<_>, Vec<_>) = blocks
        .into_iter()
        .partition(|b| blocks::access::waits(files, &catalog, b));
    let calls = match poller.lock() {
        Ok(mut p) => p.due(Instant::now(), &open),
        Err(_) => return Vec::new(),
    };
    for call in calls {
        let answer = within(link.call_action(&call.action, call.params.clone()))
            .await
            .and_then(|data| {
                if data.len() > blocks::MAX_ANSWER {
                    return Err(format!("answer too long ({} bytes)", data.len()));
                }
                serde_json::from_slice::<Value>(&data)
                    .map_err(|e| format!("unreadable answer: {e}"))
            });
        if let Err(e) = &answer {
            tracing::debug!(action = %call.action, error = %e, "block source failed");
        }
        if let Ok(mut p) = poller.lock() {
            p.record(&call, Instant::now(), answer);
        }
    }
    let Ok(p) = poller.lock() else {
        return Vec::new();
    };
    // a waiting block gets nothing, also not what another block was told
    let nothing = Poller::default();
    let inputs = |b: &blocks::Block, from: &Poller, access: Option<Access>| {
        let got = from.values(&b.spec);
        let inputs = BlockInputs {
            missing: installed.map_or_else(String::new, |i| missing(&b.spec, i)),
            access: access.unwrap_or(got.access),
            ..got
        };
        (b.id.clone(), inputs)
    };
    let open = open.iter().map(|b| inputs(b, &p, None));
    let waiting = waiting
        .iter()
        .map(|b| inputs(b, &nothing, Some(Access::Ask)));
    open.chain(waiting).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, Instant};
    use theme::look_change::Files;

    fn block(id: &str, spec: &str) -> blocks::Block {
        blocks::Block {
            id: id.into(),
            spec: blocks::parse_spec(spec).unwrap(),
            slint: String::new(),
        }
    }

    fn weather(id: &str) -> blocks::Block {
        block(
            id,
            r#"{"title":"W","sources":{"w":{"action":"weather_now","every":"15m"}},
            "fields":{"temp":{"from":"w","path":"/current/t","type":"number"},
                      "place":{"from":"w","path":"/name","type":"text"}}}"#,
        )
    }

    fn battery(id: &str) -> blocks::Block {
        block(
            id,
            r#"{"title":"B","sources":{"b":{"action":"sys_battery","every":"1m"}},
            "fields":{"level":{"from":"b","path":"/percent","type":"number"}}}"#,
        )
    }

    const MIN: Duration = Duration::from_secs(60);

    #[test]
    fn force_calls_again_but_not_more_than_every_30s() {
        let mut p = Poller::default();
        let t0 = Instant::now();
        let blocks = [weather("a"), battery("b")];
        for c in p.due(t0, &blocks) {
            p.record(&c, t0, Ok(json!({})));
        }
        assert!(
            p.due(t0 + Duration::from_secs(5), &blocks).is_empty(),
            "nothing due yet"
        );
        // too soon after the last call: nothing
        assert_eq!(
            p.force(t0 + Duration::from_secs(10), Some(&blocks[0].spec)),
            0
        );
        assert!(p.due(t0 + Duration::from_secs(10), &blocks).is_empty());
        // later: only the asked block's source
        let t1 = t0 + Duration::from_secs(40);
        assert_eq!(p.force(t1, Some(&blocks[0].spec)), 1);
        let calls = p.due(t1, &blocks);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].action, "weather_now");
        p.record(&calls[0], t1, Ok(json!({})));
        // all blocks; a call already out is left alone
        let t2 = t1 + Duration::from_secs(40);
        assert_eq!(p.force(t2, None), 2);
        assert_eq!(p.due(t2, &blocks).len(), 2);
        assert_eq!(
            p.force(t2 + Duration::from_secs(60), None),
            0,
            "both still out"
        );
    }

    fn player(id: &str) -> blocks::Block {
        block(
            id,
            r#"{"title":"M","sources":{"m":{"action":"media_status","every":"1m"}},
            "fields":{"song":{"from":"m","path":"/metadata/title","type":"text"}}}"#,
        )
    }

    #[test]
    fn music_started_after_a_silence_shows_in_seconds() {
        let mut p = Poller::default();
        let blocks = [player("m")];
        let mut t = Instant::now();
        // a stopped mpd and a browser that plays nothing: an error, every time
        for _ in 0..10 {
            let calls = p.due(t, &blocks);
            assert_eq!(calls.len(), 1, "asked every {LIVE_EVERY:?}");
            let e = "media_status: ERR_MEDIA_AMBIGUOUS: no player is playing or paused, pass `player`: [\"mpd\", \"firefox\"]";
            p.record(&calls[0], t, Err(e.into()));
            let v = p.values(&blocks[0].spec);
            assert_eq!((v.error.as_str(), &v.values["song"]), ("", &json!("")));
            t += LIVE_EVERY;
        }
        let calls = p.due(t, &blocks);
        let song = json!({"player": "mpd", "status": "Playing", "metadata": {"title": "Song"}});
        p.record(&calls[0], t, Ok(song));
        assert_eq!(p.values(&blocks[0].spec).values["song"], "Song");
        assert_eq!(p.shown_player(&blocks[0].spec).as_deref(), Some("mpd"));
        // the player is gone: so is its song
        t += LIVE_EVERY;
        let calls = p.due(t, &blocks);
        p.record(&calls[0], t, Err("ERR_MEDIA_NO_PLAYERS: no MPRIS".into()));
        assert_eq!(p.values(&blocks[0].spec).values["song"], "");
        // a real failure waits as long as the widget says, never half an hour
        for _ in 0..8 {
            t += MIN;
            let calls = p.due(t, &blocks);
            assert_eq!(calls.len(), 1);
            p.record(&calls[0], t, Err("plugin not running".into()));
        }
    }

    #[test]
    fn a_button_shows_its_effect_at_once() {
        let mut p = Poller::default();
        let t = Instant::now();
        let blocks = [player("m"), battery("b")];
        for c in p.due(t, &blocks) {
            p.record(&c, t, Ok(json!({})));
        }
        assert!(p.has_live() && p.due(t, &blocks).is_empty());
        p.hurry_live(t);
        let calls = p.due(t, &blocks);
        assert_eq!(calls.len(), 1, "only the player");
        assert_eq!(calls[0].action, "media_status");
    }

    #[test]
    fn force_skips_backoff() {
        let mut p = Poller::default();
        let t0 = Instant::now();
        let blocks = [battery("b")];
        for c in p.due(t0, &blocks) {
            p.record(&c, t0, Err("down".into()));
        }
        assert!(p.due(t0 + Duration::from_secs(35), &blocks).is_empty());
        assert_eq!(p.force(t0 + Duration::from_secs(35), None), 1);
        assert_eq!(p.due(t0 + Duration::from_secs(35), &blocks).len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_hanging_call_times_out() {
        let r: Result<(), String> = within(std::future::pending()).await;
        assert!(r.unwrap_err().contains("did not answer"), "timeout");
        let ok: Result<u8, String> = within(async { Ok(3) }).await;
        assert_eq!(ok, Ok(3));
    }

    #[test]
    fn first_tick_polls_everything() {
        let mut p = Poller::default();
        let now = Instant::now();
        let mut calls = p.due(now, &[weather("a"), battery("b")]);
        calls.sort_by(|x, y| x.action.cmp(&y.action));
        let names: Vec<_> = calls.iter().map(|c| c.action.as_str()).collect();
        assert_eq!(names, ["sys_battery", "weather_now"]);
        assert!(
            p.due(now, &[weather("a"), battery("b")]).is_empty(),
            "not twice before an answer"
        );
    }

    #[test]
    fn respects_every() {
        let mut p = Poller::default();
        let t0 = Instant::now();
        let blocks = [battery("b")];
        for c in p.due(t0, &blocks) {
            p.record(&c, t0, Ok(json!({"percent": 80})));
        }
        assert!(p.due(t0 + Duration::from_secs(59), &blocks).is_empty());
        assert_eq!(p.due(t0 + MIN, &blocks).len(), 1);
    }

    #[test]
    fn shared_source_called_once() {
        let mut p = Poller::default();
        let calls = p.due(Instant::now(), &[weather("a"), weather("b")]);
        assert_eq!(calls.len(), 1);
    }

    #[test]
    fn different_params_are_different_calls() {
        let mut p = Poller::default();
        let other = block(
            "c",
            r#"{"title":"W","sources":{"w":{"action":"weather_now","params":{"lat":1,"lon":2},"every":"15m"}}}"#,
        );
        assert_eq!(p.due(Instant::now(), &[weather("a"), other]).len(), 2);
    }

    #[test]
    fn a_plugin_that_is_starting_is_asked_every_two_seconds() {
        let mut p = Poller::default();
        let blocks = [weather("a")];
        let spec = &blocks[0].spec;
        let mut t = Instant::now();
        for e in [
            "kernel link not connected",
            "action not found",
            "network plugin error: action not found",
        ] {
            let c = p.due(t, &blocks).remove(0);
            p.record(&c, t, Err(e.into()));
            let v = p.values(spec);
            assert!(v.loading && v.error.is_empty(), "{e}: {v:?}");
            t += STARTING_EVERY;
            assert_eq!(p.starting(), Some(t));
        }
        let c = p.due(t, &blocks).remove(0);
        p.record(&c, t, Ok(json!({"name": "Tashkent"})));
        assert_eq!(p.values(spec).values["place"], "Tashkent");
        assert_eq!(p.starting(), None);
        // it restarts: what it said stays on the screen
        t += Duration::from_secs(900);
        let c = p.due(t, &blocks).remove(0);
        p.record(&c, t, Err("action not found".into()));
        let v = p.values(spec);
        assert_eq!(
            (v.error.as_str(), &v.values["place"]),
            ("", &json!("Tashkent"))
        );
        assert!(p.starting().is_some());
    }

    #[test]
    fn a_plugin_that_never_comes_is_a_failure_after_a_minute() {
        let mut p = Poller::default();
        let blocks = [battery("b")];
        let t0 = Instant::now();
        let mut t = t0;
        while !p.values(&blocks[0].spec).error.contains("not found") {
            let c = p.due(t, &blocks).remove(0);
            p.record(&c, t, Err("action not found".into()));
            t += STARTING_EVERY;
            assert!(t - t0 < 2 * MIN);
        }
        assert!(t - t0 >= MIN);
        assert_eq!(p.starting(), None);
        assert!(p.due(t, &blocks).is_empty(), "and backs off from then on");
    }

    #[test]
    fn a_refusal_is_told_from_an_empty_answer() {
        let mut p = Poller::default();
        let t = Instant::now();
        let w = weather("a");
        let c = p.due(t, std::slice::from_ref(&w)).remove(0);
        p.record(&c, t, Err("permission denied".into()));
        assert_eq!(p.values(&w.spec).access, Access::Refused);
        let b = battery("b");
        let c = p.due(t, std::slice::from_ref(&b)).remove(0);
        p.record(&c, t, Err("plugin not running".into()));
        assert_eq!(p.values(&b.spec).access, Access::Open);
    }

    #[test]
    fn error_backs_off_and_caps_at_30m() {
        let mut p = Poller::default();
        let blocks = [battery("b")];
        let mut t = Instant::now();
        let mut waits = Vec::new();
        let mut calls = p.due(t, &blocks);
        for _ in 0..8 {
            assert_eq!(calls.len(), 1);
            p.record(&calls[0], t, Err("plugin not running".into()));
            let mut wait = Duration::ZERO;
            loop {
                wait += MIN;
                calls = p.due(t + wait, &blocks);
                if !calls.is_empty() {
                    break;
                }
            }
            waits.push(wait.as_secs() / 60);
            t += wait;
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30]);
        p.record(&calls[0], t, Ok(json!({})));
        assert_eq!(
            p.due(t + MIN, &blocks).len(),
            1,
            "back to every 1m after an answer"
        );
    }

    #[test]
    fn answer_over_64kb_is_error() {
        let mut p = Poller::default();
        let t = Instant::now();
        let b = battery("b");
        let c = p.due(t, std::slice::from_ref(&b)).remove(0);
        p.record(&c, t, Ok(json!({"x": "a".repeat(blocks::MAX_ANSWER)})));
        let v = p.values(&b.spec);
        assert!(v.error.contains("too long"), "{}", v.error);
        assert_eq!(v.values["level"], json!(0.0));
    }

    #[test]
    fn values_map_fields_loading_and_error() {
        let mut p = Poller::default();
        let t = Instant::now();
        let w = weather("a");
        let v = p.values(&w.spec);
        assert!(v.loading);
        assert_eq!(v.values["temp"], json!(0.0));
        assert_eq!(v.values["place"], json!(""));
        let c = p.due(t, std::slice::from_ref(&w)).remove(0);
        p.record(
            &c,
            t,
            Ok(json!({"current": {"t": 4.5}, "name": "Tashkent"})),
        );
        let v = p.values(&w.spec);
        assert!(!v.loading);
        assert_eq!(v.error, "");
        assert_eq!(v.values, json!({"temp": 4.5, "place": "Tashkent"}));
        // a later failure keeps the last good values and says what failed
        let c = p
            .due(t + Duration::from_secs(900), std::slice::from_ref(&w))
            .remove(0);
        p.record(&c, t, Err("timeout".into()));
        let v = p.values(&w.spec);
        assert_eq!(v.values["temp"], json!(4.5));
        assert!(
            v.error.contains("weather_now") && v.error.contains("timeout"),
            "{}",
            v.error
        );
    }

    #[test]
    fn sample_is_last_good_answer() {
        let mut p = Poller::default();
        let t = Instant::now();
        let b = battery("b");
        assert!(p.sample("sys_battery").is_none());
        let c = p.due(t, std::slice::from_ref(&b)).remove(0);
        p.record(&c, t, Ok(json!({"percent": 70})));
        assert_eq!(p.sample("sys_battery"), Some(json!({"percent": 70})));
    }

    #[test]
    fn removed_blocks_are_forgotten() {
        let mut p = Poller::default();
        let t = Instant::now();
        p.due(t, &[battery("b")]);
        p.due(t, &[]);
        assert_eq!(
            p.due(t, &[battery("b")]).len(),
            1,
            "polled again when it comes back"
        );
    }

    #[test]
    fn press_runs_only_allowed_actions() {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("vynkor");
        let f = Files::new(base.join("look.json"), base.join("theme.json"));
        let code = r#"export component Block inherits Rectangle { callback press(string); }"#;
        let spec = r#"{"title":"M","buttons":{"pause":{"action":"media_play_pause"},"plan":{"say":"hi"}}}"#;
        blocks::store::put(&f, "m", code, spec, None, "assistant", "s").unwrap();
        assert_eq!(press_action(&f, "m", "pause").unwrap(), "media_play_pause");
        assert!(
            press_action(&f, "m", "plan").is_err(),
            "say is the window's job"
        );
        assert!(press_action(&f, "m", "nope").is_err());
        assert!(press_action(&f, "x", "pause").is_err());
        // a hand-edited spec with a writing action does not load at all
        std::fs::write(
            f.blocks.join("m/block.json"),
            r#"{"title":"M","buttons":{"pause":{"action":"task_delete"}}}"#,
        )
        .unwrap();
        assert!(press_action(&f, "m", "pause").is_err());
    }

    #[test]
    fn a_block_waits_only_when_none_of_its_plugins_is_here() {
        let of = |name: &str| {
            let c = blocks::Catalog::builtin();
            c.get(name).unwrap().parsed().unwrap()
        };
        let here = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect();
        assert_eq!(missing(&of("weather"), &here(&["tasks"])), "weather");
        assert_eq!(missing(&of("weather"), &here(&["weather"])), "");
        assert_eq!(missing(&of("briefing"), &here(&["tasks"])), "");
        assert_eq!(missing(&of("clock"), &here(&[])), "");
    }
}
