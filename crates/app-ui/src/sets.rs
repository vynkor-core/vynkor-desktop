//! Ready sets of the Store: plugins a person wants together, installed with
//! one button. Each plugin stays a separate process with its own permissions;
//! only the choice is shared.

pub struct Set {
    pub id: &'static str,
    /// what the set is about, in the order it is shown
    pub plugins: &'static [&'static str],
    /// what those plugins stand on; installed first and not advertised
    pub needs: &'static [&'static str],
}

pub const ALL: [Set; 5] = [
    Set {
        id: "organizer",
        plugins: &["tasks", "notes", "contacts", "calendar", "timers"],
        needs: &["database", "notify"],
    },
    Set {
        id: "online",
        plugins: &["search", "weather", "maps", "rss", "youtube"],
        needs: &["secrets", "database", "network"],
    },
    Set {
        id: "computer",
        plugins: &["system", "filesystem", "pdf", "backup"],
        needs: &[],
    },
    Set {
        id: "home",
        plugins: &["home", "mqtt", "presence"],
        needs: &["secrets", "database", "network"],
    },
    Set {
        id: "developer",
        plugins: &["github", "docker", "mcp"],
        needs: &["secrets", "network"],
    },
];

pub fn find(id: &str) -> Option<&'static Set> {
    ALL.iter().find(|s| s.id == id)
}

pub fn title(id: &str) -> String {
    use crate::i18n::tr;
    match id {
        "organizer" => tr("Organizer"),
        "online" => tr("Internet"),
        "computer" => tr("Computer"),
        "home" => tr("Smart home"),
        "developer" => tr("For developers"),
        other => other.to_string(),
    }
}
