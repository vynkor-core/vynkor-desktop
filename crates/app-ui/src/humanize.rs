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
    /// the service of the model wants another key
    ModelKey,
    /// the account of the model has no money left
    ModelMoney,
    /// too many requests, or the service is overloaded
    ModelBusy,
    /// the model took too long
    ModelSlow,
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
        Kind::ModelKey => (
            "The model refused the key",
            "The service of the model does not accept the key. Check it in Plugins, AI.",
        ),
        Kind::ModelMoney => (
            "The model's account is empty",
            "The service of the model wants a payment. Top up the account there, or pick another model.",
        ),
        Kind::ModelBusy => (
            "The model is busy",
            "The service of the model has too many requests now. Try again in a minute.",
        ),
        Kind::ModelSlow => (
            "The model did not answer",
            "It took too long this time. Ask once more; if it happens often, pick another model.",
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
    if let Some(kind) = model(&l) {
        return kind;
    }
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

/// what the `ai` plugin says about the service of the model
fn model(l: &str) -> Option<Kind> {
    if let Some((_, rest)) = l.split_once("provider returned http ") {
        let code = rest.split(|c: char| !c.is_ascii_digit()).next();
        return match code?.parse::<u16>().ok()? {
            401 | 403 => Some(Kind::ModelKey),
            402 => Some(Kind::ModelMoney),
            429 | 500..=599 => Some(Kind::ModelBusy),
            408 => Some(Kind::ModelSlow),
            _ => None,
        };
    }
    let slow = l.contains("timed out") || l.contains("timeout");
    (l.contains("chat_completion") && slow).then_some(Kind::ModelSlow)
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
    fn a_silent_model_is_not_a_lost_network() {
        for (raw, kind) in [
            ("chat_completion timed out after 30000 ms", Kind::ModelSlow),
            ("provider returned HTTP 401: bad key", Kind::ModelKey),
            (
                "provider returned HTTP 402: Insufficient Balance",
                Kind::ModelMoney,
            ),
            ("step 2: provider returned HTTP 429: {}", Kind::ModelBusy),
            ("provider returned HTTP 503: overloaded", Kind::ModelBusy),
            ("provider returned HTTP 400: {\"error\":1}", Kind::Other),
            ("weather timed out", Kind::Offline),
        ] {
            let h = humanize_error(raw);
            assert_eq!(h.kind, kind, "{raw}");
            assert_eq!(h.detail, raw);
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
