//! Which automation rules may use permissions the `automations` plugin does not have of its
//! own. The kernel gives a permission to the whole plugin (`extra_permissions` of its
//! drop-in), the plugin lets only the approved rules use it (`AUTOMATIONS_PLUGIN_APPROVED`).
//! Both are written together, and what no approved rule needs any more goes.

use std::collections::BTreeSet;

use serde_yaml::Value;

use crate::ai_setup::{env_get, env_set, load_def, Def};
use crate::config::LoadedConfig;
use crate::plugin_settings::{save, AUTOMATIONS};

pub(crate) const APPROVED: &str = "AUTOMATIONS_PLUGIN_APPROVED";

/// A rule puts event data into its actions: with these it could manage Vynkor or read
/// saved passwords, and no rule needs that
const NEVER: [&str; 2] = ["PERMISSION_KERNEL_ADMIN", "PERMISSION_SECRETS"];

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Approval {
    pub(crate) id: String,
    key: String,
    /// full names
    permissions: BTreeSet<String>,
}

fn full_name(p: &str) -> String {
    let p = p.trim().to_ascii_uppercase();
    if p.starts_with("PERMISSION_") {
        p
    } else {
        format!("PERMISSION_{p}")
    }
}

fn parse(raw: &str) -> Vec<Approval> {
    raw.split(',')
        .filter_map(|entry| {
            let [id, key, permissions] = entry.trim().split(':').collect::<Vec<_>>()[..] else {
                return None;
            };
            Some(Approval {
                id: id.into(),
                key: key.into(),
                permissions: permissions
                    .split('+')
                    .filter(|p| !p.is_empty())
                    .map(full_name)
                    .collect(),
            })
        })
        .collect()
}

fn line(list: &[Approval]) -> String {
    let one = |a: &Approval| {
        let p: Vec<&str> = a.permissions.iter().map(String::as_str).collect();
        format!("{}:{}:{}", a.id, a.key, p.join("+"))
    };
    list.iter().map(one).collect::<Vec<_>>().join(",")
}

fn all_of(list: &[Approval]) -> BTreeSet<String> {
    list.iter().flat_map(|a| a.permissions.clone()).collect()
}

/// instead of an older yes to the same rule
pub(crate) fn add(
    list: &mut Vec<Approval>,
    id: &str,
    key: &str,
    needs: &[String],
) -> Result<(), String> {
    // they go into one line of `env` between `:` and `,`
    let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !plain(id) || !plain(key) || needs.is_empty() || !needs.iter().all(|p| plain(p)) {
        return Err("this rule has nothing to allow".into());
    }
    let permissions: BTreeSet<String> = needs.iter().map(|p| full_name(p)).collect();
    if let Some(p) = NEVER.iter().find(|p| permissions.contains(**p)) {
        return Err(format!("a rule cannot be given {p}"));
    }
    list.retain(|a| a.id != id);
    list.push(Approval {
        id: id.into(),
        key: key.into(),
        permissions,
    });
    Ok(())
}

/// A list of permissions in the drop-in: `gone` leave it, `now` are there. What somebody
/// wrote by hand stays as it is
fn rewrite(
    def: &mut Def,
    key: &str,
    gone: &BTreeSet<String>,
    now: &BTreeSet<String>,
) -> Result<(), String> {
    let path = def.path.display().to_string();
    let mut list: Vec<String> = match def.doc.get(key) {
        None | Some(Value::Null) => vec![],
        Some(v) => serde_yaml::from_value(v.clone())
            .map_err(|_| format!("{path}: `{key}` is not a list"))?,
    };
    let was = list.clone();
    list.retain(|p| !gone.contains(&full_name(p)));
    for p in now {
        if !list.iter().any(|have| full_name(have) == *p) {
            list.push(p.clone());
        }
    }
    if list == was {
        return Ok(());
    }
    let map = def
        .doc
        .as_mapping_mut()
        .ok_or_else(|| format!("{path} is not a plugin definition"))?;
    if list.is_empty() {
        map.remove(key);
    } else {
        let list = list.into_iter().map(Into::into).collect();
        map.insert(key.into(), Value::Sequence(list));
    }
    Ok(())
}

/// `rules`: id and key of every rule there is. A yes to a rule that is gone or that was
/// changed goes with it; a rule without a key keeps its yes, for the plugin it calls may
/// be stopped for a while. False when nothing changed
pub(crate) fn change(
    cfg: &LoadedConfig,
    rules: &[(String, String)],
    f: impl FnOnce(&mut Vec<Approval>) -> Result<(), String>,
) -> Result<bool, String> {
    let mut def = load_def(cfg, AUTOMATIONS)?;
    let had = def.doc.clone();
    let env = def.env()?;
    let raw = env_get(&env, APPROVED)
        .unwrap_or_default()
        .trim()
        .to_string();
    if raw == "*" {
        return Err(format!(
            "{} approves every rule ({APPROVED}=*): change it there",
            def.path.display()
        ));
    }
    let mut list = parse(&raw);
    let before = all_of(&list);
    f(&mut list)?;
    list.retain(|a| {
        rules
            .iter()
            .any(|(id, key)| *id == a.id && (key.is_empty() || *key == a.key))
    });
    let now = all_of(&list);
    let gone: BTreeSet<String> = before.difference(&now).cloned().collect();
    if line(&list) != raw {
        def.edit(|env| {
            if list.is_empty() {
                env.retain(|e| e.split('=').next() != Some(APPROVED));
            } else {
                env_set(env, APPROVED, &line(&list));
            }
        })?;
    }
    rewrite(&mut def, "extra_permissions", &gone, &now)?;
    // a limit somebody set would cut the new permission off again; no limit needs nothing
    if def
        .doc
        .get("permissions")
        .and_then(Value::as_sequence)
        .is_some_and(|l| !l.is_empty())
    {
        rewrite(&mut def, "permissions", &BTreeSet::new(), &now)?;
    }
    if def.doc == had {
        return Ok(false);
    }
    save(&def)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;

    fn computer(drop_in: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("plugins.d")).unwrap();
        std::fs::write(
            d.path().join("plugins.d/automations.yaml"),
            format!("id: automations\nbinary: /x/automations\n{drop_in}"),
        )
        .unwrap();
        let main = d.path().join("config.yaml");
        let data = d.path().join("data");
        std::fs::write(&main, format!("data_dir: {}\n", data.display())).unwrap();
        (d, main)
    }

    fn now(main: &std::path::Path) -> (String, Vec<String>, Vec<String>) {
        let def = config::load(main).unwrap().kernel.plugins[0].clone();
        let env = env_get(&def.env, APPROVED).unwrap_or_default().to_string();
        (env, def.extra_permissions, def.permissions)
    }

    fn yes(main: &std::path::Path, id: &str, key: &str, needs: &[&str], rules: &[(&str, &str)]) {
        let needs: Vec<String> = needs.iter().map(|s| s.to_string()).collect();
        let cfg = config::load(main).unwrap();
        assert!(change(&cfg, &owned(rules), |l| add(l, id, key, &needs)).unwrap());
    }

    fn owned(rules: &[(&str, &str)]) -> Vec<(String, String)> {
        let own = |(a, b): &(&str, &str)| (a.to_string(), b.to_string());
        rules.iter().map(own).collect()
    }

    const NET: &str = "PERMISSION_NETWORK";
    const AUDIO: &str = "PERMISSION_AUDIO";

    #[test]
    fn the_plugin_has_what_its_approved_rules_need_and_no_more() {
        let (_d, main) = computer("extra_permissions: [home]\n");
        let rules = [("1", "aa"), ("2", "bb")];
        yes(&main, "1", "aa", &[NET], &rules);
        yes(&main, "2", "bb", &[NET, AUDIO], &rules);
        let (env, extra, limit) = now(&main);
        assert_eq!(env, format!("1:aa:{NET},2:bb:{AUDIO}+{NET}"));
        assert_eq!(extra, ["home", NET, AUDIO]);
        assert!(limit.is_empty(), "no limit was set, none appears");

        // rule 2 is deleted: sound goes, the internet is still needed by 1
        let cfg = config::load(&main).unwrap();
        assert!(change(&cfg, &owned(&[("1", "aa")]), |_| Ok(())).unwrap());
        assert_eq!(now(&main).1, ["home", NET]);
        // its plugin is stopped: the key is not known, the yes stays
        let cfg = config::load(&main).unwrap();
        assert!(!change(&cfg, &owned(&[("1", "")]), |_| Ok(())).unwrap());
        // rule 1 was edited
        assert!(change(&cfg, &owned(&[("1", "cc")]), |_| Ok(())).unwrap());
        assert_eq!(now(&main), (String::new(), vec!["home".into()], vec![]));
    }

    #[test]
    fn a_limit_lets_the_approved_permission_through() {
        let (_d, main) = computer("permissions: [storage, notify]\n");
        yes(&main, "1", "aa", &[NET], &[("1", "aa")]);
        assert_eq!(now(&main).2, ["storage", "notify", NET]);
    }

    #[test]
    fn some_things_are_never_given_to_a_rule() {
        let (_d, main) = computer("");
        let cfg = config::load(&main).unwrap();
        let rules = owned(&[("1", "aa")]);
        for (id, key, need) in [
            ("1", "aa", "PERMISSION_SECRETS"),
            ("1", "aa", "kernel_admin"),
            ("1,2", "aa", NET),
            ("1", "a:b", NET),
            ("1", "", NET),
        ] {
            let needs = [need.to_string()];
            assert!(change(&cfg, &rules, |l| add(l, id, key, &needs)).is_err());
        }
        assert_eq!(now(&main), (String::new(), vec![], vec![]));
    }

    #[test]
    fn an_approval_of_everything_is_left_to_who_wrote_it() {
        let (_d, main) = computer("env: [\"AUTOMATIONS_PLUGIN_APPROVED=*\"]\n");
        let cfg = config::load(&main).unwrap();
        assert!(change(&cfg, &[], |_| Ok(())).is_err());
        assert_eq!(now(&main).0, "*");
    }
}
