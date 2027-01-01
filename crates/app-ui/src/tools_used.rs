//! Which plugins an answer came from: the calls the host kept with the turn
//! (`tool_trace`), a line for each plugin, in the order they were first used.

use serde_json::Value;

use crate::i18n::tr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Used {
    /// the plugin's id, `phone` or `desktop`; the window picks the icon by it
    pub plugin: String,
    pub name: String,
    /// what it did, in words: «See the weather, See the forecast»
    pub what: String,
    /// every call to it failed
    pub failed: bool,
}

/// what a phone offers the agent for a goal it started, without a device name
const PHONE: [&str; 15] = [
    "flashlight",
    "calls",
    "sms",
    "contacts",
    "calendar",
    "launcher",
    "ringer",
    "dnd",
    "brightness",
    "clipboard",
    "battery",
    "geo",
    "wifi",
    "bluetooth",
    "device",
];

/// The plugin of an action. The actions of a plugin share their first word, and a client
/// computer has no manifests of the host to look them up in
fn plugin_of(tool: &str) -> &str {
    // `<phone>.<ability>`
    if tool.contains('.') || PHONE.contains(&tool) {
        return "phone";
    }
    if matches!(tool, "home_get" | "home_arrange") || tool.starts_with("plugin_settings_") {
        return "desktop";
    }
    let first = tool.split('_').next().unwrap_or_default();
    match first {
        "look" | "block" | "automation" => "desktop",
        "alarm" | "timer" => "timers",
        "bt" | "wifi" => "connectivity",
        "budget" | "currency" | "expense" | "unit" => "money",
        "chat" => "chats",
        "cloud" => "cloud-sync",
        "contact" => "contacts",
        "container" => "docker",
        "db" => "database",
        "document" | "images" => "pdf",
        "event" | "google" => "calendar",
        "fs" => "filesystem",
        "gh" => "github",
        "goal" | "memory" | "owner" | "routine" => "agent",
        "http" => "network",
        "index" => "indexer",
        "launch" => "launcher",
        "map" | "place" | "places" | "route" => "maps",
        "note" => "notes",
        "push" => "notify",
        "rule" => "automations",
        "schedule" => "scheduler",
        "secret" => "secrets",
        "stt" | "tts" => "speech",
        "sys" => "system",
        "task" => "tasks",
        "tg" => "telegram",
        "tgbot" => "telegram-bot",
        "vec" => "vector-db",
        "web" | "wiki" => "search",
        other => other,
    }
}

pub fn name_of(plugin: &str, tool: &str) -> String {
    let own = match plugin {
        "desktop" => return "Vynkor".into(),
        "phone" => {
            return match tool.rsplit_once('.') {
                Some((device, _)) => device.to_string(),
                None => tr("Phone"),
            }
        }
        "docker" => "Docker",
        "github" => "GitHub",
        "mcp" => "MCP",
        "mqtt" => "MQTT",
        "pdf" => "PDF",
        "telegram" => "Telegram",
        "youtube" => "YouTube",
        other => other,
    };
    crate::store::plugin_copy(plugin, own, "").0
}

/// an action in words, or its own name
pub fn in_words(tool: &str) -> String {
    crate::access::known_label(tool)
        .or_else(|| done(tool))
        .unwrap_or_else(|| tool.to_string())
}

/// What a call did, in short: several actions may share the words, so the page of
/// permissions does not use them
fn done(tool: &str) -> Option<String> {
    Some(tr(match tool {
        "contact_list" | "contact_resolve" | "contact_get" => "Find a contact",
        "contact_create" => "Add a contact",
        "contact_update" => "Edit a contact",
        "contact_birthdays" => "See birthdays",
        "tg_send_message" => "Send a message",
        "tg_get_history" | "tg_get_message" | "tg_get_unread" | "tg_list_unread" => "Read messages",
        "tg_search" => "Search messages",
        "tg_list_dialogs" => "List the chats",
        "home_set" | "home_set_confirmed" => "Switch a device",
        "home_devices" => "List the devices",
        "home_state" | "home_telemetry" | "home_history" => "See the state of devices",
        "home_scene_run" => "Run a scene",
        "home_scenes" => "List the scenes",
        "web_search" | "wiki_search" => "Search the web",
        "web_read" | "wiki_read" | "http_request" => "Read a page",
        "email_list" => "List the mail",
        "email_read" | "email_attachment" => "Read a letter",
        "email_send" | "email_reply" => "Send a letter",
        "email_draft" => "Save a draft",
        "event_create" | "google_event_create" => "Create an event",
        "event_list"
        | "event_get"
        | "event_upcoming"
        | "google_event_list"
        | "google_event_get"
        | "google_calendar_free_busy" => "See the calendar",
        "event_update" | "google_event_update" => "Edit an event",
        "event_delete" | "google_event_delete" => "Delete an event",
        "media_play" | "media_play_pause" => "Play",
        "media_pause" | "media_stop" => "Pause",
        "media_next" | "media_prev" => "Switch the track",
        "media_volume" => "Change the volume",
        "media_status" | "media_list_players" => "See what is playing",
        "fs_list" | "fs_search" => "Find files",
        "fs_read" => "Read a file",
        "fs_write" => "Write a file",
        "fs_move" | "fs_rename" => "Move a file",
        "fs_delete" => "Delete a file",
        "launch" => "Open an app",
        "launch_command" => "Run a command",
        "launch_list" => "List the apps",
        "timer_set" => "Set a timer",
        "alarm_set" => "Set an alarm",
        "timer_list" => "List the timers",
        "timer_cancel" | "timer_stop" => "Stop a timer",
        "place_search" | "places_nearby" | "place_reverse" => "Find a place",
        "route_plan" => "Plan a route",
        "currency_convert" | "currency_rates" => "See exchange rates",
        "unit_convert" => "Convert units",
        "expense_add" => "Write down an expense",
        "expense_list" | "expense_summary" | "budget_status" => "See the spending",
        "browser_open" | "browser_navigate" => "Open a page",
        "browser_page_text" | "browser_active_tab" | "browser_tabs" => "Read the open tabs",
        "clipboard_read" | "clipboard_history" => "Read the clipboard",
        "clipboard_write" => "Copy to the clipboard",
        "window_focus" => "Switch the window",
        "window_close" => "Close a window",
        "window_list" | "window_active" => "List the windows",
        "capture_screenshot" => "Take a screenshot",
        "capture_ocr" => "Read the text on the screen",
        "notify_send" | "push_send" => "Send a notification",
        "rss_articles" | "rss_fetch" | "rss_fetch_all" | "rss_list" => "Read the news",
        "youtube_search" | "youtube_info" => "Find a video",
        "youtube_transcript" => "Read what is said in a video",
        "youtube_play" => "Play a video",
        "chat_search" | "chat_session_read" | "chat_sessions_list" => "Look in past chats",
        "flashlight" => "Flashlight",
        "calls" => "Calls",
        "sms" => "SMS",
        "contacts" => "Contacts",
        "calendar" => "Calendar",
        "launcher" => "Apps",
        "ringer" => "Ringer mode",
        "dnd" => "Do Not Disturb",
        "brightness" => "Screen brightness",
        "clipboard" => "Clipboard",
        "battery" => "Battery",
        "geo" => "Location",
        "wifi" => "Wi-Fi",
        "bluetooth" => "Bluetooth",
        "device" => "About the phone",
        _ => return None,
    }))
}

/// `tool_trace` of a stored turn: `[{tool, error?, …}]`
pub fn from_trace(trace: &Value) -> Vec<Used> {
    let mut out: Vec<(Used, Vec<String>)> = Vec::new();
    for call in trace.as_array().into_iter().flatten() {
        let tool = call["tool"].as_str().unwrap_or_default();
        let tool: String = tool.chars().filter(|c| !c.is_control()).take(80).collect();
        if tool.is_empty() {
            continue;
        }
        let plugin = plugin_of(&tool);
        let name = name_of(plugin, &tool);
        let failed = call["error"].as_str().is_some_and(|e| !e.is_empty());
        // what a phone can do is called the same with its name in front and without
        let bare = tool.rsplit('.').next().unwrap_or(&tool);
        let what = in_words(bare);
        match out
            .iter_mut()
            .find(|(u, _)| u.plugin == plugin && u.name == name)
        {
            Some((u, all)) => {
                u.failed &= failed;
                if !all.contains(&what) {
                    all.push(what);
                }
            }
            None => out.push((
                Used {
                    plugin: plugin.to_string(),
                    name,
                    what: String::new(),
                    failed,
                },
                vec![what],
            )),
        }
    }
    out.into_iter()
        .map(|(mut u, what)| {
            u.what = what.join(", ");
            u
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn calls_are_gathered_by_plugin() {
        let used = from_trace(&json!([
            {"tool": "weather_now", "args": "{}", "result": "sunny", "ms": 12},
            {"tool": "note_create", "error": "no"},
            {"tool": "weather_forecast", "error": "timeout"},
            {"tool": "weather_now"},
            {"tool": "my-phone.battery"},
            {"tool": ""}, {"args": "x"}, 7]));
        let short: Vec<_> = used
            .iter()
            .map(|u| (u.plugin.as_str(), u.name.as_str(), u.failed))
            .collect();
        assert_eq!(
            short,
            [
                ("weather", "Weather", false),
                ("notes", "Notes", true),
                ("phone", "my-phone", false)
            ]
        );
        assert_eq!(used[0].what, "See the weather, See the forecast");
        assert_eq!(used[2].what, "Battery");
        assert!(from_trace(&Value::Null).is_empty());
    }

    #[test]
    fn an_action_leads_to_its_plugin() {
        for (tool, plugin) in [
            ("home_set", "home"),
            ("home_arrange", "desktop"),
            ("block_put", "desktop"),
            ("plugin_settings_set", "desktop"),
            ("bt_connect", "connectivity"),
            ("web_search", "search"),
            ("tg_send_message", "telegram"),
            ("google_event_create", "calendar"),
            ("wifi", "phone"),
            ("wifi_scan", "connectivity"),
            ("somebody_else", "somebody"),
        ] {
            assert_eq!(plugin_of(tool), plugin, "{tool}");
        }
        assert_eq!(name_of("github", "gh_search"), "GitHub");
    }
}
