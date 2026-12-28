//! What a plugin is for, in five groups a person can tell apart. The Plugins and
//! the Store screens list them in this order; the registry's own categories
//! («data», «integration», …) describe how a plugin is built.

pub const EVERYDAY: &str = "everyday";
pub const HOME: &str = "home";
pub const COMPUTER: &str = "computer";
pub const ASSISTANT: &str = "assistant";
/// what the other plugins stand on
pub const BASE: &str = "base";
pub const OTHER: &str = "other";

pub const ALL: [&str; 6] = [EVERYDAY, HOME, COMPUTER, ASSISTANT, BASE, OTHER];

/// `category` is the registry's; empty when only the id is known
pub fn of(slug: &str, category: &str) -> &'static str {
    match slug {
        "calendar" | "tasks" | "notes" | "contacts" | "email" | "weather" | "rss" | "search"
        | "telegram" | "telegram-bot" | "github" | "timers" | "maps" | "money" | "youtube"
        | "docker" | "mcp" => EVERYDAY,
        "home" | "presence" | "mqtt" | "media" | "library" => HOME,
        "system" | "launcher" | "window" | "filesystem" | "clipboard" | "browser"
        | "connectivity" | "hotkey" | "input" | "a11y" | "capture" | "notify" | "metrics"
        | "uptime" | "cloud-sync" | "backup" | "pdf" => COMPUTER,
        "ai" | "agent" | "speech" | "daemon" | "automations" | "scheduler" | "indexer"
        | "chats" => ASSISTANT,
        "database" | "vector-db" | "secrets" | "network" | "mic" | "sound" | "sync"
        | "sync-client" | "stt" | "tts" => BASE,
        _ => match category {
            "productivity" | "integration" => EVERYDAY,
            "iot" | "media" => HOME,
            "desktop" | "system" | "hardware" => COMPUTER,
            "ai" | "voice" | "automation" => ASSISTANT,
            "data" | "network" | "security" | "audio" => BASE,
            _ => OTHER,
        },
    }
}

pub fn title(group: &str) -> String {
    use crate::i18n::tr;
    match group {
        EVERYDAY => tr("Everyday"),
        HOME => tr("Home and media"),
        COMPUTER => tr("Computer"),
        ASSISTANT => tr("Assistant"),
        BASE => tr("Behind the scenes"),
        _ => tr("Other"),
    }
}

/// `items` split by group, in the order of `ALL`, without the empty groups
pub fn split<T>(items: Vec<T>, group: impl Fn(&T) -> &'static str) -> Vec<(&'static str, Vec<T>)> {
    let mut out: Vec<(&str, Vec<T>)> = ALL.iter().map(|g| (*g, Vec::new())).collect();
    for item in items {
        let g = group(&item);
        if let Some((_, list)) = out.iter_mut().find(|(name, _)| *name == g) {
            list.push(item);
        }
    }
    out.retain(|(_, list)| !list.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_known_plugin_keeps_its_group_and_a_new_one_follows_its_category() {
        assert_eq!(of("weather", ""), EVERYDAY);
        assert_eq!(of("mqtt", "integration"), HOME);
        assert_eq!(of("brand-new", "integration"), EVERYDAY);
        assert_eq!(of("brand-new", ""), OTHER);
    }

    #[test]
    fn groups_come_in_one_order_and_empty_ones_are_left_out() {
        let g = split(vec!["database", "weather", "agent", "notes"], |s| of(s, ""));
        assert_eq!(
            g,
            [
                (EVERYDAY, vec!["weather", "notes"]),
                (ASSISTANT, vec!["agent"]),
                (BASE, vec!["database"]),
            ]
        );
    }
}
