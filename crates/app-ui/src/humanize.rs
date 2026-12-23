//! Raw error text in, a sentence a person can act on out: what happened, what to do,
//! and the technical text kept for «Details».

/// the known kinds of failure
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// the app's socket is not there: the background app is not started
    NoSocket,
    /// the socket is there but nobody answers: the core is down
    CoreDown,
    /// the OS or the host said no
    Denied,
    /// no route to the internet or the host
    Offline,
    /// already a plain sentence from the core
    Plain,
    /// anything else
    Other,
}

/// what the error card shows
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Human {
    pub kind: Kind,
    pub title: String,
    pub text: String,
    /// the raw text for «Details»; empty when the text already says it all
    pub detail: String,
}

/// classify a raw error; unknown technical text gets a general sentence and goes to «Details»
pub fn humanize_error(raw: &str) -> Human {
    let raw = raw.trim();
    if raw.is_empty() {
        return Human {
            kind: Kind::Plain,
            title: String::new(),
            text: String::new(),
            detail: String::new(),
        };
    }
    let kind = classify(raw);
    let (title, text) = match kind {
        Kind::NoSocket => (
            "Vynkor isn't running",
            "The background app is not started. Start Vynkor again, then try once more.",
        ),
        Kind::CoreDown => (
            "The assistant isn't running",
            "Vynkor's core has stopped. Restart Vynkor to start it again.",
        ),
        Kind::Denied => (
            "Not allowed",
            "This device has no permission for that. On the host, open Devices and check what it may do.",
        ),
        Kind::Offline => (
            "No connection",
            "Vynkor can't reach the network or the host. Check the connection and try again.",
        ),
        Kind::Plain => ("Couldn't do that", ""),
        Kind::Other => (
            "Something went wrong",
            "Vynkor couldn't finish that. Try again; if it happens again, the details help find the cause.",
        ),
    };
    let (text, detail) = if kind == Kind::Plain {
        (sentence(raw), String::new())
    } else {
        (crate::i18n::tr(text), raw.to_string())
    };
    Human {
        kind,
        title: crate::i18n::tr(title),
        text,
        detail,
    }
}

fn classify(raw: &str) -> Kind {
    let l = raw.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| l.contains(w));
    if has(&[
        "permission denied",
        "os error 13",
        "forbidden",
        "not permitted",
        "access denied",
    ]) {
        Kind::Denied
    } else if has(&[
        "connection refused",
        "os error 111",
        "kernel is not running",
        "kernel not running",
    ]) {
        Kind::CoreDown
    } else if has(&["cannot reach the app", "socket"])
        && has(&["no such file", "os error 2)", "not found"])
    {
        Kind::NoSocket
    } else if has(&[
        "dns error",
        "failed to lookup",
        "network is unreachable",
        "os error 101",
        "no route to host",
        "timed out",
        "unreachable",
        "error sending request",
    ]) {
        Kind::Offline
    } else if raw.len() <= 160
        && !has(&[
            "os error",
            "::",
            "{",
            "}",
            "(",
            "error:",
            "http",
            "unexpected",
        ])
    {
        Kind::Plain
    } else {
        Kind::Other
    }
}

/// first letter up, a full stop at the end
fn sentence(s: &str) -> String {
    let mut c = s.chars();
    let Some(f) = c.next() else {
        return String::new();
    };
    let mut out: String = f.to_uppercase().collect();
    out.push_str(c.as_str());
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_socket() {
        let h = humanize_error("cannot reach the app: No such file or directory (os error 2)");
        assert_eq!(h.kind, Kind::NoSocket);
        assert_eq!(h.title, "Vynkor isn't running");
        assert!(h.text.contains("Start Vynkor"));
        assert_eq!(
            h.detail,
            "cannot reach the app: No such file or directory (os error 2)"
        );
    }

    #[test]
    fn core_down() {
        assert_eq!(
            humanize_error("cannot reach the app: Connection refused (os error 111)").kind,
            Kind::CoreDown
        );
        assert_eq!(humanize_error("kernel is not running").kind, Kind::CoreDown);
    }

    #[test]
    fn denied() {
        assert_eq!(
            humanize_error("Permission denied (os error 13)").kind,
            Kind::Denied
        );
        assert_eq!(
            humanize_error("forbidden: needs grant devices").kind,
            Kind::Denied
        );
    }

    #[test]
    fn offline() {
        for raw in [
            "error sending request for url (https://store.vynkor.dev/index.json): dns error: failed to lookup address information",
            "Network is unreachable (os error 101)",
            "operation timed out",
            "unreachable: host 192.168.1.5:7311",
        ] {
            assert_eq!(humanize_error(raw).kind, Kind::Offline, "{raw}");
        }
    }

    #[test]
    fn plain_sentence_kept_without_details() {
        let h = humanize_error("plugin weather is not installed");
        assert_eq!(h.kind, Kind::Plain);
        assert_eq!(h.text, "Plugin weather is not installed.");
        assert_eq!(h.detail, "");
    }

    #[test]
    fn technical_text_goes_to_details() {
        let raw = "unexpected reply: Ok { data: Object {} }";
        let h = humanize_error(raw);
        assert_eq!(h.kind, Kind::Other);
        assert_eq!(h.title, "Something went wrong");
        assert_eq!(h.detail, raw);
        assert!(!h.text.contains("Object"));
    }

    #[test]
    fn empty_is_empty() {
        let h = humanize_error("  ");
        assert_eq!(h.title, "");
        assert_eq!(h.text, "");
        assert_eq!(h.detail, "");
    }
}
