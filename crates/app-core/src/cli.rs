use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Parser, Subcommand};
use vynkor::cli::{Cli, Commands};

#[derive(Parser, Debug)]
#[command(name = "vynkor-desktop", version)]
pub struct AppCli {
    /// config path; default $VYN_CONFIG or ~/.config/vyn/config.yaml
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,
    #[command(subcommand)]
    pub cmd: Option<AppCmd>,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum AppCmd {
    /// Used by the macOS launcher to select its pairing screen.
    #[cfg(target_os = "macos")]
    #[command(hide = true)]
    MacPairState,
    #[cfg(target_os = "macos")]
    #[command(hide = true)]
    MacStartHost,
    /// the built-in plugin of a client, started by its kernel
    #[command(hide = true)]
    DevicePlugin,
    /// run the app (default)
    Run,
    /// show the app window (starts it if needed)
    Open,
    /// connect to a host: reads its pairing link from stdin (hidden when typed;
    /// never an argument, the process list would show it)
    Join {
        /// how this computer is called; the host names the device when it mints the link
        #[arg(long)]
        name: Option<String>,
    },
    /// talk to the running app over its ctl socket
    Ctl {
        #[command(subcommand)]
        cmd: CtlCmd,
    },
    /// the color theme (theme.json): set a seed or palette, reset, show
    Theme {
        #[command(subcommand)]
        cmd: ThemeCmd,
    },
    /// the look (look.json): sizes, navigation, home layout, orb
    Look {
        #[command(subcommand)]
        cmd: LookCmd,
    },
    /// free blocks on the home screen, written by the assistant
    Block {
        #[command(subcommand)]
        cmd: BlockCmd,
    },
    /// developer passthrough to the kernel cli (device, devices, token, tls, plugin)
    Vyn {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum ThemeCmd {
    /// change the theme: exactly one of --seed, --file, --reset
    #[command(group(clap::ArgGroup::new("what").required(true).args(["seed", "file", "reset"])))]
    Set {
        /// derive the palette from this color, #RRGGBB
        #[arg(long)]
        seed: Option<String>,
        /// use this palette file (same format as theme.json)
        #[arg(long)]
        file: Option<PathBuf>,
        /// remove theme.json: the system accent or the built-in color applies
        #[arg(long)]
        reset: bool,
    },
    /// where the colors come from and the main tokens
    Show,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum LookCmd {
    /// set one key: text_scale, density, radius, nav, home.layout, home.today,
    /// home.cards (comma list), orb, animations, sounds
    Set { key: String, value: String },
    /// apply a ready-made look: berry or night (other keys in the file are cleared)
    Preset { name: String },
    /// the resolved look and where it comes from
    Show,
    /// remove look.json
    Reset,
    /// the assistant's recent look changes, newest first
    History,
    /// undo the assistant's last look change
    Undo,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum BlockCmd {
    /// the blocks, their place on home and whether they work
    List,
    /// a block's spec and code
    Show { id: String },
    /// remove a block (undo with `look undo`)
    Rm { id: String },
    /// the ready-made blocks `block add` takes
    Presets,
    /// put a ready-made block on home (undo with `look undo`)
    Add {
        preset: String,
        /// block id; the preset's name when absent
        #[arg(long)]
        id: Option<String>,
        /// your picture, for presets that show one (photo)
        #[arg(long)]
        image: Option<std::path::PathBuf>,
        /// place in «Today», 0 = top
        #[arg(long)]
        position: Option<usize>,
    },
    /// fetch a block's data now (every block's without an id); the app must
    /// be running. `kill -USR1 <vynkor-desktop pid>` does the same for all
    Refresh { id: Option<String> },
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum CtlCmd {
    /// Show the running app window without starting a second core.
    #[cfg(target_os = "macos")]
    #[command(hide = true)]
    ShowWindow,
    /// connection state as the tray shows it
    Status,
    /// one agent turn, as if spoken; the answer is read out too
    Say {
        /// print the answer only
        #[arg(long)]
        no_speak: bool,
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// a typed turn into a chat, next to the voice conversation; prints the answer
    /// and `session: <id>`
    Chat {
        /// the chat to continue; omitted: a new chat
        #[arg(long)]
        session: Option<String>,
        #[arg(required = true, trailing_var_arg = true)]
        text: Vec<String>,
    },
    /// push-to-talk without the hotkey
    Ptt {
        #[arg(value_enum)]
        action: PttArg,
    },
    /// answer a pending confirmation
    Confirm {
        #[arg(value_enum)]
        answer: YesNo,
    },
    /// secrets the app reads, e.g. a voice API key
    Secret {
        #[command(subcommand)]
        cmd: SecretCmd,
    },
    /// chat history: list, show, search, delete
    History {
        #[command(subcommand)]
        cmd: HistoryCmd,
    },
    /// paired devices (host only): list, pair, grants, revoke, remove
    Devices {
        #[command(subcommand)]
        cmd: Option<DevicesCmd>,
    },
    /// reconnect to the host (client only)
    Reconnect,
    /// the saved settings, as the settings screen shows them (no secrets)
    Settings,
    /// stop cleanly and start again with the saved settings
    Restart,
    /// the app's own updates: what is known, `check` for one, `install` it
    Update {
        #[arg(value_enum)]
        action: Option<UpdateArg>,
    },
    /// one question through the agent, to check the AI works
    AiTest,
    /// the plugin store: list or search the catalog, install, update, remove
    Store {
        #[command(subcommand)]
        cmd: Option<StoreCmd>,
    },
    /// plugins of this computer (or the host with --host): list, logs, start, stop, restart
    Plugins {
        #[arg(long)]
        host: bool,
        #[command(subcommand)]
        cmd: Option<PluginsCmd>,
    },
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum DevicesCmd {
    /// mint a pairing link (single use); prints a secret
    Pair {
        name: String,
        #[arg(long, default_value = "user", value_parser = ["guest", "user", "owner"])]
        preset: String,
        /// over the internet through Vynkor Relay instead of the local network
        #[arg(long)]
        relay: bool,
    },
    /// how Vynkor Relay is doing; `on` or `off` switches it
    Relay {
        #[arg(value_enum)]
        turn: Option<OnOff>,
    },
    /// change what a device may do: replace with a preset, then add/remove single grants
    Grants {
        id: String,
        #[arg(long, value_parser = ["guest", "user", "owner"])]
        preset: Option<String>,
        #[arg(long, value_delimiter = ',')]
        add: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        remove: Vec<String>,
    },
    /// lock a device out now
    Revoke { id: String },
    /// delete a device record
    Remove { id: String },
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnOff {
    On,
    Off,
}

impl DevicesCmd {
    pub fn request(self) -> ipc_local::Request {
        use ipc_local::Request;
        match self {
            DevicesCmd::Pair {
                name,
                preset,
                relay: true,
            } => Request::PairVia {
                name,
                preset,
                relay: true,
            },
            DevicesCmd::Pair { name, preset, .. } => Request::PairStart { name, preset },
            DevicesCmd::Relay { turn: None } => Request::RelayGet,
            DevicesCmd::Relay { turn: Some(t) } => Request::RelaySet { on: t == OnOff::On },
            DevicesCmd::Grants {
                id,
                preset,
                add,
                remove,
            } => Request::DeviceGrants {
                id,
                preset,
                add,
                remove,
            },
            DevicesCmd::Revoke { id } => Request::DeviceRevoke { id },
            DevicesCmd::Remove { id } => Request::DeviceRemove { id },
        }
    }
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum StoreCmd {
    /// the catalog, filtered by every word of QUERY
    Search {
        query: Vec<String>,
        /// skip the cached registry
        #[arg(long)]
        refresh: bool,
    },
    /// install or update; asks before granting the permissions it needs
    Install {
        slug: String,
        /// grant the permissions without asking
        #[arg(long)]
        yes: bool,
    },
    /// remove a plugin and its drop-in
    Remove { slug: String },
    /// install the base plugins a host needs
    Base,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum PluginsCmd {
    /// the newest log lines
    Logs {
        id: String,
        #[arg(long, default_value_t = 200)]
        lines: u32,
    },
    Start {
        id: String,
    },
    Stop {
        id: String,
    },
    Restart {
        id: String,
    },
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum HistoryCmd {
    /// recent sessions, newest first
    List {
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(long, value_enum)]
        kind: Option<KindArg>,
        /// continue after the cursor printed by a previous list
        #[arg(long)]
        before: Option<String>,
    },
    /// the turns of one session
    Show {
        id: String,
        #[arg(long, default_value_t = 20)]
        last: u32,
    },
    /// find sessions by what was said
    Search {
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(required = true, trailing_var_arg = true)]
        query: Vec<String>,
    },
    /// remove a session (needs the host)
    Delete { id: String },
    /// the periodic cleanup review: show it, accept groups or dismiss it (needs the host)
    Review {
        /// the review id printed by `ctl history review`; required to act on it
        #[arg(long)]
        review: Option<String>,
        /// carry out these groups (e.g. junk,compress)
        #[arg(
            long,
            value_delimiter = ',',
            conflicts_with = "dismiss",
            requires = "review"
        )]
        accept: Vec<String>,
        /// with --accept: keep these sessions
        #[arg(long, value_delimiter = ',', requires = "accept")]
        exclude: Vec<String>,
        /// decline the whole review
        #[arg(long, requires = "review")]
        dismiss: bool,
    },
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum KindArg {
    Chat,
    Voice,
}

impl KindArg {
    pub fn as_str(self) -> &'static str {
        match self {
            KindArg::Chat => "chat",
            KindArg::Voice => "voice",
        }
    }
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum SecretCmd {
    /// store NAME; the value is read from stdin (hidden at a terminal)
    Set { name: String },
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateArg {
    Check,
    Install,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum PttArg {
    Start,
    Stop,
    /// start, or stop when already listening; for a desktop that runs a command on a key
    Toggle,
    Cancel,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum YesNo {
    Yes,
    No,
}

/// the kernel supervisor re-executes current_exe() as `<exe> __shim <plugin> ...`,
/// on Linux only: elsewhere there is no sandbox to set up
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn is_shim_invocation(argv: &[OsString]) -> bool {
    argv.get(1).is_some_and(|a| a == "__shim")
}

/// parse `vyn <args>` with the kernel parser; only library-backed subcommands are allowed.
/// the kernel's own `-c/--config` is overridden with the resolved app config path.
pub fn parse_kernel_cmd(args: &[String], config_path: &str) -> anyhow::Result<Commands> {
    let argv = std::iter::once("vyn".to_string()).chain(args.iter().cloned());
    let cli = match Cli::try_parse_from(argv) {
        Ok(c) => c,
        // help, version and usage errors: print like the kernel would, then exit
        Err(e) => e.exit(),
    };
    let mut cmd = cli.command;
    match &mut cmd {
        Commands::Plugin { config, .. }
        | Commands::Devices { config, .. }
        | Commands::Token { config, .. }
        | Commands::Device { config, .. }
        | Commands::Tls { config, .. } => *config = config_path.to_string(),
        _ => {
            let name = args
                .iter()
                .find(|a| !a.starts_with('-'))
                .map_or("", String::as_str);
            anyhow::bail!(
                "use the vyn binary for '{name}' (start/stop/status/logs are managed by the app)"
            );
        }
    }
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn shim_argv_is_detected_before_clap() {
        assert!(is_shim_invocation(&os(&[
            "vynkor-desktop",
            "__shim",
            "/bin/true"
        ])));
        assert!(!is_shim_invocation(&os(&[
            "vynkor-desktop",
            "vyn",
            "__shim"
        ])));
        assert!(!is_shim_invocation(&os(&["vynkor-desktop"])));
    }

    #[test]
    fn vyn_start_is_refused() {
        let err = parse_kernel_cmd(&["start".into()], "/x.yaml")
            .err()
            .expect("refused");
        assert!(
            err.to_string().contains("use the vyn binary for 'start'"),
            "{err}"
        );
    }

    #[test]
    fn vyn_allowed_cmd_gets_resolved_config() {
        let c = parse_kernel_cmd(&["tls".into(), "status".into()], "/x.yaml");
        match c {
            Ok(Commands::Tls { config, .. }) => assert_eq!(config, "/x.yaml"),
            _ => panic!("expected tls"),
        }
    }

    #[test]
    fn theme_set_flags_are_exclusive_and_required() {
        let parse =
            |a: &[&str]| AppCli::try_parse_from(["vynkor-desktop", "theme"].iter().chain(a));
        assert!(parse(&["set"]).is_err());
        assert!(parse(&["set", "--seed", "#FF0000", "--reset"]).is_err());
        assert!(parse(&["set", "--seed", "#FF0000", "--file", "p.json"]).is_err());
        assert!(parse(&["set", "--file", "p.json", "--reset"]).is_err());
        let c = parse(&["set", "--seed", "#FF0000"]).unwrap();
        assert_eq!(
            c.cmd,
            Some(AppCmd::Theme {
                cmd: ThemeCmd::Set {
                    seed: Some("#FF0000".into()),
                    file: None,
                    reset: false
                }
            })
        );
        assert!(matches!(
            parse(&["set", "--reset"]).unwrap().cmd,
            Some(AppCmd::Theme {
                cmd: ThemeCmd::Set { reset: true, .. }
            })
        ));
        assert!(matches!(
            parse(&["show"]).unwrap().cmd,
            Some(AppCmd::Theme {
                cmd: ThemeCmd::Show
            })
        ));
    }

    #[test]
    fn look_commands_parse() {
        let parse = |a: &[&str]| AppCli::try_parse_from(["vynkor-desktop", "look"].iter().chain(a));
        assert_eq!(
            parse(&["set", "home.today", "left"]).unwrap().cmd,
            Some(AppCmd::Look {
                cmd: LookCmd::Set {
                    key: "home.today".into(),
                    value: "left".into()
                }
            })
        );
        assert_eq!(
            parse(&["preset", "night"]).unwrap().cmd,
            Some(AppCmd::Look {
                cmd: LookCmd::Preset {
                    name: "night".into()
                }
            })
        );
        assert!(parse(&["set", "nav"]).is_err());
        assert!(matches!(
            parse(&["show"]).unwrap().cmd,
            Some(AppCmd::Look { cmd: LookCmd::Show })
        ));
        assert!(matches!(
            parse(&["reset"]).unwrap().cmd,
            Some(AppCmd::Look {
                cmd: LookCmd::Reset
            })
        ));
    }

    #[test]
    fn block_commands_parse() {
        let parse =
            |a: &[&str]| AppCli::try_parse_from(["vynkor-desktop", "block"].iter().chain(a));
        assert_eq!(
            parse(&["list"]).unwrap().cmd,
            Some(AppCmd::Block {
                cmd: BlockCmd::List
            })
        );
        assert_eq!(
            parse(&["show", "weather"]).unwrap().cmd,
            Some(AppCmd::Block {
                cmd: BlockCmd::Show {
                    id: "weather".into()
                }
            })
        );
        assert_eq!(
            parse(&["rm", "weather"]).unwrap().cmd,
            Some(AppCmd::Block {
                cmd: BlockCmd::Rm {
                    id: "weather".into()
                }
            })
        );
        assert!(parse(&["rm"]).is_err());
        assert_eq!(
            parse(&["add", "photo", "--image", "/tmp/me.png", "--position", "1"])
                .unwrap()
                .cmd,
            Some(AppCmd::Block {
                cmd: BlockCmd::Add {
                    preset: "photo".into(),
                    id: None,
                    image: Some("/tmp/me.png".into()),
                    position: Some(1),
                }
            })
        );
        assert_eq!(
            parse(&["refresh"]).unwrap().cmd,
            Some(AppCmd::Block {
                cmd: BlockCmd::Refresh { id: None }
            })
        );
        assert_eq!(
            parse(&["presets"]).unwrap().cmd,
            Some(AppCmd::Block {
                cmd: BlockCmd::Presets
            })
        );
    }

    #[test]
    fn devices_commands_map_to_requests() {
        use ipc_local::Request;
        let req = |a: &[&str]| match AppCli::try_parse_from(
            ["vynkor-desktop", "ctl", "devices"].iter().chain(a),
        )
        .unwrap()
        .cmd
        {
            Some(AppCmd::Ctl {
                cmd: CtlCmd::Devices { cmd },
            }) => cmd.map_or(Request::DeviceList, DevicesCmd::request),
            other => panic!("{other:?}"),
        };
        assert_eq!(req(&[]), Request::DeviceList);
        assert_eq!(
            req(&["pair", "phone"]),
            Request::PairStart {
                name: "phone".into(),
                preset: "user".into()
            }
        );
        assert_eq!(
            req(&["pair", "tv", "--preset", "guest"]),
            Request::PairStart {
                name: "tv".into(),
                preset: "guest".into()
            }
        );
        assert_eq!(
            req(&[
                "grants",
                "d1",
                "--add",
                "plugins.logs,devices.manage",
                "--remove",
                "plugins.control"
            ]),
            Request::DeviceGrants {
                id: "d1".into(),
                preset: None,
                add: vec!["plugins.logs".into(), "devices.manage".into()],
                remove: vec!["plugins.control".into()],
            }
        );
        assert_eq!(
            req(&["revoke", "d1"]),
            Request::DeviceRevoke { id: "d1".into() }
        );
        assert!(AppCli::try_parse_from([
            "vynkor-desktop",
            "ctl",
            "devices",
            "pair",
            "x",
            "--preset",
            "root"
        ])
        .is_err());
    }

    #[test]
    fn join_takes_no_link_argument() {
        let c = AppCli::try_parse_from(["vynkor-desktop", "join", "--name", "laptop"]).unwrap();
        assert_eq!(
            c.cmd,
            Some(AppCmd::Join {
                name: Some("laptop".into())
            })
        );
        // a link on the command line would show in the process list
        assert!(AppCli::try_parse_from(["vynkor-desktop", "join", "vynkor://pair?d=x"]).is_err());
        let c = AppCli::try_parse_from(["vynkor-desktop", "ctl", "settings"]).unwrap();
        assert!(matches!(
            c.cmd,
            Some(AppCmd::Ctl {
                cmd: CtlCmd::Settings
            })
        ));
    }

    #[test]
    fn open_parses() {
        let c = AppCli::try_parse_from(["vynkor-desktop", "open"]).unwrap();
        assert_eq!(c.cmd, Some(AppCmd::Open));
    }

    #[test]
    fn ctl_say_joins_words() {
        let c =
            AppCli::try_parse_from(["vynkor-desktop", "ctl", "say", "open", "firefox"]).unwrap();
        assert_eq!(
            c.cmd,
            Some(AppCmd::Ctl {
                cmd: CtlCmd::Say {
                    no_speak: false,
                    text: vec!["open".into(), "firefox".into()]
                }
            })
        );
        assert!(AppCli::try_parse_from(["vynkor-desktop", "ctl", "say"]).is_err());
        let c =
            AppCli::try_parse_from(["vynkor-desktop", "ctl", "say", "--no-speak", "hi"]).unwrap();
        assert!(matches!(
            c.cmd,
            Some(AppCmd::Ctl {
                cmd: CtlCmd::Say { no_speak: true, .. }
            })
        ));
    }

    #[test]
    fn ctl_ptt_and_confirm_parse() {
        let c = AppCli::try_parse_from(["vynkor-desktop", "ctl", "ptt", "start"]).unwrap();
        assert_eq!(
            c.cmd,
            Some(AppCmd::Ctl {
                cmd: CtlCmd::Ptt {
                    action: PttArg::Start
                }
            })
        );
        let c = AppCli::try_parse_from(["vynkor-desktop", "ctl", "confirm", "no"]).unwrap();
        assert_eq!(
            c.cmd,
            Some(AppCmd::Ctl {
                cmd: CtlCmd::Confirm { answer: YesNo::No }
            })
        );
        assert!(AppCli::try_parse_from(["vynkor-desktop", "ctl", "confirm", "maybe"]).is_err());
    }

    #[test]
    fn ctl_secret_set_takes_no_value_argument() {
        let c = AppCli::try_parse_from(["vynkor-desktop", "ctl", "secret", "set", "k"]).unwrap();
        assert_eq!(
            c.cmd,
            Some(AppCmd::Ctl {
                cmd: CtlCmd::Secret {
                    cmd: SecretCmd::Set { name: "k".into() }
                }
            })
        );
        // a value on the command line would land in shell history and ps
        assert!(
            AppCli::try_parse_from(["vynkor-desktop", "ctl", "secret", "set", "k", "sk-x"])
                .is_err()
        );
    }

    #[test]
    fn vyn_args_pass_through_with_hyphens() {
        let c =
            AppCli::try_parse_from(["vynkor-desktop", "vyn", "device", "list", "--json"]).unwrap();
        assert_eq!(
            c.cmd,
            Some(AppCmd::Vyn {
                args: vec!["device".into(), "list".into(), "--json".into()]
            })
        );
    }

    fn ctl(args: &[&str]) -> CtlCmd {
        let mut argv = vec!["vynkor-desktop", "ctl"];
        argv.extend(args);
        match AppCli::try_parse_from(argv).unwrap().cmd {
            Some(AppCmd::Ctl { cmd }) => cmd,
            other => panic!("not a ctl command: {other:?}"),
        }
    }

    #[test]
    fn history_list_defaults_and_flags() {
        assert_eq!(
            ctl(&["history", "list"]),
            CtlCmd::History {
                cmd: HistoryCmd::List {
                    limit: 20,
                    kind: None,
                    before: None
                }
            }
        );
        assert_eq!(
            ctl(&["history", "list", "--limit", "5", "--kind", "voice", "--before", "9:s"]),
            CtlCmd::History {
                cmd: HistoryCmd::List {
                    limit: 5,
                    kind: Some(KindArg::Voice),
                    before: Some("9:s".into())
                }
            }
        );
    }

    #[test]
    fn history_show_search_delete_parse() {
        assert_eq!(
            ctl(&["history", "show", "abc", "--last", "3"]),
            CtlCmd::History {
                cmd: HistoryCmd::Show {
                    id: "abc".into(),
                    last: 3
                }
            }
        );
        assert_eq!(
            ctl(&["history", "search", "hello", "world"]),
            CtlCmd::History {
                cmd: HistoryCmd::Search {
                    limit: 20,
                    query: vec!["hello".into(), "world".into()]
                }
            }
        );
        assert_eq!(
            ctl(&["history", "delete", "abc"]),
            CtlCmd::History {
                cmd: HistoryCmd::Delete { id: "abc".into() }
            }
        );
        assert!(AppCli::try_parse_from(["vynkor-desktop", "ctl", "history", "search"]).is_err());
    }

    #[test]
    fn history_review_forms_parse() {
        assert_eq!(
            ctl(&["history", "review"]),
            CtlCmd::History {
                cmd: HistoryCmd::Review {
                    review: None,
                    accept: vec![],
                    exclude: vec![],
                    dismiss: false
                }
            }
        );
        assert_eq!(
            ctl(&[
                "history",
                "review",
                "--review",
                "r1",
                "--accept",
                "junk,compress",
                "--exclude",
                "a,b"
            ]),
            CtlCmd::History {
                cmd: HistoryCmd::Review {
                    review: Some("r1".into()),
                    accept: vec!["junk".into(), "compress".into()],
                    exclude: vec!["a".into(), "b".into()],
                    dismiss: false
                }
            }
        );
        assert_eq!(
            ctl(&["history", "review", "--review", "r1", "--dismiss"]),
            CtlCmd::History {
                cmd: HistoryCmd::Review {
                    review: Some("r1".into()),
                    accept: vec![],
                    exclude: vec![],
                    dismiss: true
                }
            }
        );
    }

    #[test]
    fn history_review_accept_and_dismiss_conflict() {
        let argv = ["vynkor-desktop", "ctl", "history", "review"];
        let with = |extra: &[&str]| AppCli::try_parse_from(argv.iter().chain(extra));
        let r = ["--review", "r1"];
        assert!(with(&["--review", "r1", "--accept", "junk", "--dismiss"]).is_err());
        assert!(with(&[&r[..], &["--exclude", "a"]].concat()).is_err());
        assert!(
            with(&["--accept", "junk"]).is_err(),
            "accept needs --review"
        );
        assert!(with(&["--dismiss"]).is_err(), "dismiss needs --review");
        assert!(with(&[&r[..], &["--accept", "junk"]].concat()).is_ok());
    }
}
