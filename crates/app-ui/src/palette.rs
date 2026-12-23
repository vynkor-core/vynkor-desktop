//! Palette to Slint `Theme` tokens (pure; the setters live in main.rs).

use theme::{Rgb, Scheme, TOKENS};

/// every token of the scheme as (kebab-case name, color), in `TOKENS` order
pub fn tokens_for_slint(scheme: &Scheme) -> Vec<(String, Rgb)> {
    TOKENS
        .iter()
        .filter_map(|t| scheme.get(t).map(|c| (kebab(t), c)))
        .collect()
}

/// `onSecondaryContainer` -> `on-secondary-container`
fn kebab(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for c in name.chars() {
        if c.is_uppercase() {
            out.push('-');
            out.extend(c.to_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_to_slint_tokens_covers_all_27() {
        let p = theme::resolve(
            std::path::Path::new("/nonexistent/theme.json"),
            &theme::NoSystem,
        );
        let t = tokens_for_slint(p.active());
        assert_eq!(t.len(), TOKENS.len());
        let names: Vec<&str> = t.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"on-secondary-container"));
        assert!(names.contains(&"surface-container-high"));
        assert!(names.contains(&"surface-container-low"));
        assert!(names.contains(&"on-tertiary-container"));
        assert_eq!(t.len(), 27);
        assert!(names.contains(&"primary"));
        assert!(names.iter().all(|n| !n.chars().any(|c| c.is_uppercase())));
    }
}
