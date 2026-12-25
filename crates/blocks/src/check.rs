//! what a block's code may do, and the compile check against its spec

use std::path::{Path, PathBuf};

use slint_interpreter::{Compiler, ComponentDefinition, DiagnosticLevel, ValueType};

use crate::spec::{BlockSpec, FieldKind, MAX_SLINT};

/// the `vynkor` library source, the only import a block may use
pub const LIBRARY: &str = include_str!("library.slint");

const BLOCK_DIR: &str = "/vynkor-block";
const LIBRARY_NAME: &str = "vynkor";
const EXPORT_GLOBALS: &str = "export { Theme, Look, Icons, Card } from \"vynkor\";";
const MAX_ERRORS: usize = 10;

fn block_path() -> PathBuf {
    Path::new(BLOCK_DIR).join("block.slint")
}

/// text rules checked before the compiler sees the code: size, no
/// `@image-url`, and every `import` is `import { … } from "vynkor";`
pub fn guard(source: &str) -> Result<(), String> {
    if source.len() > MAX_SLINT {
        return Err(format!(
            "block.slint is {} bytes, the limit is {MAX_SLINT}",
            source.len()
        ));
    }
    if source.contains("@image-url") {
        return Err("@image-url is not allowed in a block; use Icons from \"vynkor\"".into());
    }
    let only = "a block may import only \"vynkor\": import { Theme, Look, Label, Big, Btn, Tile, Icon, Icons } from \"vynkor\";";
    let bytes = source.as_bytes();
    let mut at = 0;
    while let Some(i) = source[at..].find("import") {
        let start = at + i;
        at = start + "import".len();
        let before_ok = start == 0 || !is_ident(bytes[start - 1]);
        let rest = &source[at..];
        if !before_ok || !rest.starts_with(|c: char| c.is_whitespace() || c == '{' || c == '"') {
            continue;
        }
        let rest = rest.trim_start();
        if rest.starts_with('"') {
            return Err(only.into());
        }
        let Some(names) = rest.strip_prefix('{') else {
            continue;
        };
        let Some(close) = names.find('}') else {
            return Err(only.into());
        };
        let tail = names[close + 1..].trim_start();
        let Some(tail) = tail.strip_prefix("from") else {
            return Err(only.into());
        };
        if !tail.trim_start().starts_with("\"vynkor\"") {
            return Err(only.into());
        }
    }
    Ok(())
}

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn want_type(kind: &FieldKind) -> (ValueType, &'static str) {
    match kind {
        FieldKind::Text => (ValueType::String, "string"),
        FieldKind::Number => (ValueType::Number, "float"),
        FieldKind::Bool => (ValueType::Bool, "bool"),
        FieldKind::Time(_) => (ValueType::String, "string"),
        FieldKind::Image => (ValueType::Image, "image"),
        FieldKind::List(_) => (ValueType::Model, "[{...: string}]"),
    }
}

fn builtin_type(name: &str) -> Option<(ValueType, &'static str)> {
    Some(match name {
        "now-time" | "now-date" | "weekday" | "status" | "last-reply" | "last-chat-title"
        | "error" => (ValueType::String, "string"),
        "minute" => (ValueType::Number, "int"),
        "loading" => (ValueType::Bool, "bool"),
        _ => return None,
    })
}

/// a compiler set up for blocks: imports resolve only to the `vynkor` library
fn compiler() -> Compiler {
    let mut c = Compiler::default();
    c.set_include_paths(Vec::new());
    c.set_file_loader(move |path| {
        // `guard` lets only the import "vynkor" through; which folder it is said to be in
        // depends on where the app was started: Slint looks around there first
        let answer = if path.file_name() == Some(LIBRARY_NAME.as_ref()) {
            Ok(LIBRARY.to_string())
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("a block may import only \"vynkor\", not {}", path.display()),
            ))
        };
        Box::pin(async move { Some(answer) })
    });
    c
}

const HEADER: &str = "export component Block inherits Rectangle {";

/// A root that is not a Window gets wrapped in one with the style's opaque
/// background, so the block becomes a transparent Window on the same line
/// (error positions stay right).
fn as_window(source: &str) -> Result<String, String> {
    let at = source
        .find(HEADER)
        .ok_or("1:1: block.slint must have `export component Block inherits Rectangle {`")?;
    let mut out = String::with_capacity(source.len() + 32);
    out.push_str(&source[..at]);
    out.push_str("export component Block inherits Window { background: transparent;");
    out.push_str(&source[at + HEADER.len()..]);
    Ok(out)
}

/// check the code against the rules and its spec, and build it;
/// errors are `line:col: message` lines
pub fn compile(source: &str, spec: &BlockSpec) -> Result<ComponentDefinition, String> {
    guard(source)?;
    // the app sets the library's globals on the instance, which it can only
    // reach when the main file exports them; appended so positions stay right
    let full = format!("{}\n{EXPORT_GLOBALS}\n", as_window(source)?);
    let result = spin_on::spin_on(compiler().build_from_source(full, block_path()));
    let errors: Vec<String> = result
        .diagnostics()
        .filter(|d| d.level() == DiagnosticLevel::Error)
        .take(MAX_ERRORS)
        .map(|d| {
            let (line, col) = d.line_column();
            format!("{line}:{col}: {}", d.message())
        })
        .collect();
    if !errors.is_empty() {
        // the root is a Window only behind the scenes
        let mut text = errors.join("\n").replace("Element 'Window'", "Block");
        if text.contains("Duplicated property binding") {
            text.push_str(
                "\nNote: Block's root must not set background; put a Rectangle inside for one",
            );
        }
        return Err(text);
    }
    let def = result
        .component("Block")
        .ok_or("block.slint must have `export component Block`")?;

    let props: Vec<(String, ValueType)> = def.properties().collect();
    let has = |name: &str| props.iter().find(|(n, _)| n == name).map(|(_, t)| *t);
    let mut problems = Vec::new();
    for (name, field) in &spec.fields {
        let (want, spelled) = want_type(&field.kind);
        match has(name) {
            None => problems.push(format!(
                "field {name:?} needs `in property <{spelled}> {name};` in Block"
            )),
            Some(t) if t != want => problems.push(format!(
                "property {name:?} must be <{spelled}> to match block.json"
            )),
            Some(_) => {}
        }
    }
    for name in spec.images.keys() {
        match has(name) {
            None => problems.push(format!(
                "image {name:?} needs `in property <image> {name};` in Block"
            )),
            Some(t) if t != ValueType::Image => problems.push(format!(
                "property {name:?} must be <image> to match block.json"
            )),
            Some(_) => {}
        }
    }
    for name in spec.texts.keys() {
        match has(name) {
            None => problems.push(format!(
                "text {name:?} needs `in property <string> {name};` in Block"
            )),
            Some(t) if t != ValueType::String => problems.push(format!(
                "property {name:?} must be <string> to match block.json"
            )),
            Some(_) => {}
        }
    }
    for (name, t) in &props {
        if let Some((want, spelled)) = builtin_type(name) {
            if *t != want {
                problems.push(format!("built-in input {name:?} must be <{spelled}>"));
            }
        }
    }
    if !spec.buttons.is_empty() && !def.callbacks().any(|c| c == "press") {
        problems.push("block.json has buttons, so Block needs `callback press(string);`".into());
    }
    if !problems.is_empty() {
        return Err(problems.join("\n"));
    }
    Ok(def)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::parse_spec;

    /// Slint looks for the import beside the app's current folder first
    #[test]
    fn a_folder_called_vynkor_where_the_app_starts_changes_nothing() {
        const INSIDE: &str = "VYNKOR_TEST_FOLDER";
        if std::env::var_os(INSIDE).is_some() {
            let p = crate::builtin().iter().find(|p| p.name == "clock");
            if let Err(e) = p.unwrap().check() {
                panic!("{e}");
            }
            return;
        }
        // the current folder belongs to the whole process, so in one of its own
        for make in [
            |p: &Path| std::fs::create_dir(p).unwrap(),
            |p: &Path| std::fs::write(p, "not slint").unwrap(),
        ] {
            let d = tempfile::tempdir().unwrap();
            make(&d.path().join("vynkor"));
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "check::tests::a_folder_called_vynkor_where_the_app_starts_changes_nothing",
                ])
                .env(INSIDE, "1")
                .current_dir(d.path())
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && text.contains("1 passed"), "{text}");
        }
    }

    #[test]
    fn images_and_time_need_matching_properties() {
        let spec = parse_spec(
            r#"{"title":"P","images":{"cat":"cat.png"},
               "sources":{"m":{"action":"media_status","every":"1m"}},
               "fields":{"cover":{"from":"m","path":"/art","type":"image"},
                         "at":{"from":"m","path":"/t","type":"time"}}}"#,
        )
        .unwrap();
        let good = r#"import { Picture } from "vynkor";
export component Block inherits Rectangle {
    in property <image> cat;
    in property <image> cover;
    in property <string> at;
    Picture { source: cat; }
}"#;
        if let Err(e) = compile(good, &spec) {
            panic!("{e}");
        }
        let missing = r#"import { Label } from "vynkor";
export component Block inherits Rectangle {
    in property <string> cat;
    in property <string> cover;
    in property <string> at;
}"#;
        let e = compile(missing, &spec).err().expect("should not compile");
        assert!(e.contains("\"cat\" must be <image>"), "{e}");
        assert!(e.contains("\"cover\" must be <image>"), "{e}");
    }

    const SPEC: &str = r#"{"title":"Weather",
        "sources":{"w":{"action":"weather_now","every":"15m"}},
        "fields":{"temp":{"from":"w","path":"/current/temperature_2m","type":"number"},
                  "events":{"from":"w","path":"/e","type":"list","item":{"title":"/t"}}},
        "buttons":{"pause":{"action":"media_play_pause"}}}"#;

    const GOOD: &str = r#"
import { Theme, Look, Label, Big, Btn, Tile, Icon, Icons } from "vynkor";
export component Block inherits Rectangle {
    in property <float> temp;
    in property <[{title: string}]> events;
    in property <string> now-time;
    in property <bool> loading;
    callback press(string);
    VerticalLayout {
        spacing: 8px;
        Big { text: loading ? "…" : round(temp) + "°"; }
        for e in events: Label { text: e.title; }
        Label { text: now-time; color: Theme.on-surface-variant; }
        Btn { text: "Pause"; clicked => { root.press("pause"); } }
        Icon { source: Icons.schedule; }
    }
}
"#;

    fn err(src: &str) -> String {
        compile(src, &spec()).err().expect("should not compile")
    }

    fn spec() -> crate::spec::BlockSpec {
        parse_spec(SPEC).unwrap()
    }

    #[test]
    fn compiles_a_good_block() {
        if let Err(e) = compile(GOOD, &spec()) {
            panic!("{e}");
        }
    }

    #[test]
    fn reports_syntax_error_with_position() {
        let bad = GOOD.replacen(
            "callback press(string);",
            "callback press(string);\n Text {",
            1,
        );
        let e = err(&bad);
        let first = e.lines().next().unwrap();
        let (pos, _) = first.split_once(": ").expect(first);
        let (l, c) = pos.split_once(':').expect(first);
        assert!(
            l.parse::<usize>().is_ok() && c.parse::<usize>().is_ok(),
            "{e}"
        );
    }

    #[test]
    fn rejects_other_imports() {
        let bad = format!("import {{ X }} from \"/etc/passwd\";\n{GOOD}");
        let e = err(&bad);
        assert!(e.contains("only \"vynkor\""), "{e}");
        let font = format!("import \"/home/x/font.ttf\";\n{GOOD}");
        assert!(guard(&font).is_err());
        let widgets = GOOD.replace("\"vynkor\"", "\"std-widgets.slint\"");
        assert!(guard(&widgets).is_err());
    }

    #[test]
    fn loader_refuses_relative_vynkor_lookalikes() {
        let sneaky = GOOD.replace("\"vynkor\"", "\"../vynkor\"");
        assert!(compile(&sneaky, &spec()).is_err());
    }

    #[test]
    fn loader_alone_refuses_other_files() {
        let src =
            "import { X } from \"/etc/hostname\";\nexport component Block inherits Rectangle {}";
        let r = spin_on::spin_on(compiler().build_from_source(src.into(), block_path()));
        assert!(r.has_errors());
        let lib = "import { Theme } from \"vynkor\";\nexport component Block inherits Rectangle { background: Theme.primary; }";
        let r = spin_on::spin_on(compiler().build_from_source(lib.into(), block_path()));
        assert!(!r.has_errors());
    }

    #[test]
    fn rejects_image_url() {
        let bad = GOOD.replace("Icons.schedule", "@image-url(\"/etc/hosts.png\")");
        let e = err(&bad);
        assert!(e.contains("@image-url"), "{e}");
    }

    #[test]
    fn rejects_big_code() {
        let big = format!("{GOOD}\n//{}", "x".repeat(33 * 1024));
        assert!(guard(&big).is_err());
    }

    #[test]
    fn rejects_missing_field_property() {
        let bad = GOOD.replace("in property <float> temp;", "");
        let bad = bad.replace("round(temp)", "1");
        let e = err(&bad);
        assert!(e.contains("temp"), "{e}");
    }

    #[test]
    fn rejects_wrong_property_type() {
        let bad = GOOD
            .replace("in property <float> temp;", "in property <string> temp;")
            .replace("round(temp) + \"°\"", "temp");
        let e = err(&bad);
        assert!(e.contains("temp"), "{e}");
        let bad = GOOD
            .replace(
                "in property <bool> loading;",
                "in property <string> loading;",
            )
            .replace("loading ? \"…\" : ", "");
        let e = err(&bad);
        assert!(e.contains("loading"), "{e}");
    }

    #[test]
    fn requires_press_when_buttons() {
        let bad = GOOD
            .replace("callback press(string);", "")
            .replace("root.press(\"pause\");", "");
        let e = err(&bad);
        assert!(e.contains("press"), "{e}");
    }

    #[test]
    fn root_is_transparent_and_positions_stay() {
        let full = as_window(GOOD).unwrap();
        assert!(full.contains("inherits Window { background: transparent;"));
        assert_eq!(full.lines().count(), GOOD.lines().count());
        let bad = GOOD.replace(
            "callback press(string);",
            "callback press(string);\n    background: red;",
        );
        let e = err(&bad);
        assert!(e.contains("must not set background"), "{e}");
        let wrong_base = GOOD.replace("inherits Rectangle", "inherits VerticalLayout");
        assert!(err(&wrong_base).contains("inherits Rectangle"));
    }

    #[test]
    fn requires_block_component() {
        let bad = GOOD.replace("export component Block", "export component Other");
        let e = err(&bad);
        assert!(e.contains("Block"), "{e}");
    }

    #[test]
    fn library_matches_app_theme() {
        let names = |src: &str, global: &str| -> Vec<String> {
            let start = src.find(&format!("global {global} {{")).unwrap();
            let body = &src[start..];
            let body = &body[..body.find("\n}").unwrap()];
            body.lines()
                .filter_map(|l| {
                    let l = l.trim();
                    let rest = l.split_once("property <")?.1;
                    let (ty, rest) = rest.split_once('>')?;
                    let name = rest.trim().split([':', ';']).next()?.trim();
                    Some(format!("{ty} {name}"))
                })
                .collect()
        };
        let theme = include_str!("../../app-ui/ui/theme.slint");
        let look = include_str!("../../app-ui/ui/look.slint");
        for (src, g) in [(theme, "Theme"), (look, "Look")] {
            let app = names(src, g);
            let lib = names(LIBRARY, g);
            assert!(!app.is_empty());
            for p in &app {
                assert!(lib.contains(p), "library {g} lacks {p}");
            }
        }
    }
}
