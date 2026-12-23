fn main() {
    // texts are English in the code; `translations/<lang>/LC_MESSAGES/app-ui.po` carries the
    // others. No per-component context, so the Rust side (`i18n::tr`) reads the same catalog.
    let config = slint_build::CompilerConfiguration::new()
        .with_bundled_translations("translations")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);
    slint_build::compile_with_config("ui/app.slint", config).expect("compiling the slint ui");
    println!("cargo:rerun-if-changed=translations");
    catalog("translations/ru/LC_MESSAGES/app-ui.po");
    block_icons();
}

/// the icons free blocks get as `Icons.<name>`: `(kebab-name, svg bytes)`
fn block_icons() {
    let dir = std::path::Path::new("ui/icons");
    println!("cargo:rerun-if-changed=ui/icons");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("ui/icons")
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".svg"))
        .collect();
    names.sort();
    let mut out = String::from("pub const BLOCK_ICONS: &[(&str, &[u8])] = &[\n");
    for n in names {
        let kebab = n.trim_end_matches(".svg").replace('_', "-");
        out.push_str(&format!(
            "    ({kebab:?}, include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/ui/icons/{n}\"))),\n"
        ));
    }
    out.push_str("];\n");
    let path = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("block_icons.rs");
    std::fs::write(path, out).unwrap();
}

/// the `.po` as two sorted tables for `i18n`: `RU` (plain texts) and `RU_PLURAL` (by the
/// singular English form). Only the subset of the format this repo writes: one-line or
/// continued `"..."` strings, `msgid`, `msgid_plural`, `msgstr`, `msgstr[n]`.
fn catalog(path: &str) {
    let text = std::fs::read_to_string(path).expect("the .po file");
    let unq = |l: &str| -> String {
        let l = l.trim();
        let inner = &l[l.find('"').unwrap() + 1..l.rfind('"').unwrap()];
        inner
            .replace("\\n", "\n")
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
    };
    let mut plain: Vec<(String, String)> = Vec::new();
    let mut plural: Vec<(String, Vec<String>)> = Vec::new();
    let (mut id, mut idp, mut s, mut forms) = (
        None::<String>,
        None::<String>,
        None::<String>,
        Vec::<String>::new(),
    );
    let mut field = "";
    let mut flush = |id: &mut Option<String>,
                     idp: &mut Option<String>,
                     s: &mut Option<String>,
                     forms: &mut Vec<String>| {
        if let Some(k) = id.take().filter(|k| !k.is_empty()) {
            if idp.take().is_some() {
                plural.push((k, std::mem::take(forms)));
            } else if let Some(v) = s.take() {
                plain.push((k, v));
            }
        }
        *idp = None;
        *s = None;
        forms.clear();
    };
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if t.starts_with("msgid_plural") {
            idp = Some(unq(t));
            field = "idp";
        } else if t.starts_with("msgid") {
            flush(&mut id, &mut idp, &mut s, &mut forms);
            id = Some(unq(t));
            field = "id";
        } else if t.starts_with("msgstr[") {
            forms.push(unq(t));
            field = "form";
        } else if t.starts_with("msgstr") {
            s = Some(unq(t));
            field = "str";
        } else if t.starts_with('"') {
            let more = unq(t);
            match field {
                "id" => id.as_mut().unwrap().push_str(&more),
                "idp" => idp.as_mut().unwrap().push_str(&more),
                "str" => s.as_mut().unwrap().push_str(&more),
                "form" => forms.last_mut().unwrap().push_str(&more),
                _ => {}
            }
        }
    }
    flush(&mut id, &mut idp, &mut s, &mut forms);
    plain.sort();
    plain.dedup_by(|a, b| a.0 == b.0);
    plural.sort();
    let mut out = String::from("pub static RU: &[(&str, &str)] = &[\n");
    for (k, v) in &plain {
        out.push_str(&format!("    ({k:?}, {v:?}),\n"));
    }
    out.push_str("];\npub static RU_PLURAL: &[(&str, &[&str])] = &[\n");
    for (k, v) in &plural {
        out.push_str(&format!("    ({k:?}, &{v:?}),\n"));
    }
    out.push_str("];\n");
    let dest = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("catalog.rs");
    std::fs::write(dest, out).unwrap();
}
