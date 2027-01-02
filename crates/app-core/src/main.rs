mod cli;

use std::ffi::OsString;

use anyhow::{anyhow, Result};
use app_core::agent_link::{AgentLink, LinkAuth};
use app_core::config::{self, AppRole, LoadedConfig};
use app_core::ctl::{self, CtlServer};
use app_core::devices::Devices;
use app_core::history::{query::Source, sync::Syncer, HistoryStore};
use app_core::kernel::{kernel_config, KernelHandle};
use app_core::ptt;
use app_core::status::{self, diagnose, LocalFacts};
use app_core::ui_events::{self, UiHub};
use app_core::ui_proc::{locate_ui_binary, UiProcess};
use app_core::voice;
use clap::Parser;
use ipc_local::{Request, Response};
use platform::TrayEvent;
use tokio::sync::watch;
use tracing::{info, warn};
use vynkor::cli::{device, devices, plugin, tls, token, Commands};
use vynkor::embed::InstanceLockError;

use cli::{
    AppCli, AppCmd, BlockCmd, CtlCmd, HistoryCmd, LookCmd, PluginsCmd, PttArg, SecretCmd, StoreCmd,
    ThemeCmd, UpdateArg, YesNo,
};

fn main() -> Result<()> {
    // before any tls client is built
    vynkor::utils::tls::install_crypto_provider();

    // sandbox shim: the kernel supervisor re-executes us as `__shim <plugin> ...`.
    // must run before the tokio runtime exists (unshare needs a single thread)
    // and before app clap parsing (which would reject `__shim`).
    let argv: Vec<OsString> = std::env::args_os().collect();
    #[cfg(target_os = "linux")]
    if cli::is_shim_invocation(&argv) {
        if let Commands::Shim {
            plugin_binary,
            args,
        } = vynkor::cli::Cli::parse_from(&argv).command
        {
            let code = match vynkor::plugins::shim::run(&plugin_binary, &args) {
                Ok(code) => code,
                Err(e) => {
                    eprintln!("shim: {e:#}");
                    1
                }
            };
            std::process::exit(code);
        }
    }

    // an app opened from Finder does not see what Homebrew installed (ffmpeg,
    // pdftotext); nothing else runs yet, so the variable is safe to change
    #[cfg(target_os = "macos")]
    std::env::set_var(
        "PATH",
        with_homebrew(&std::env::var("PATH").unwrap_or_default()),
    );

    let app = AppCli::parse_from(&argv);
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(dispatch(app))
}

/// `path` with the folders of Homebrew at the end, unless they are there
#[cfg(any(target_os = "macos", test))]
fn with_homebrew(path: &str) -> String {
    let mut dirs: Vec<&str> = path.split(':').filter(|d| !d.is_empty()).collect();
    for d in ["/usr/bin", "/bin", "/opt/homebrew/bin", "/usr/local/bin"] {
        if !dirs.contains(&d) {
            dirs.push(d);
        }
    }
    dirs.join(":")
}

async fn dispatch(app: AppCli) -> Result<()> {
    let path = config::resolve_config_path(app.config.as_deref());
    let bare = app.cmd.is_none();
    match app.cmd.unwrap_or(AppCmd::Run) {
        AppCmd::Run => {
            let cfg = config::load(&path)?;
            // a second bare launch opens the running app's window instead of failing
            if bare {
                if let Ok(socket) = ctl::socket_path(&cfg.desktop) {
                    match ctl::request_within(&socket, &Request::OpenWindow, OPEN_TIMEOUT).await {
                        Ok(resp) => return report(&resp),
                        Err(e) if is_timeout(&e) => {
                            eprintln!("{e}");
                            std::process::exit(1);
                        }
                        // nobody answers: this launch becomes the app
                        Err(_) => {}
                    }
                }
            }
            info!(role = ?cfg.desktop.role, path = %cfg.path.display(), "config loaded");
            run(cfg, false).await
        }
        #[cfg(target_os = "macos")]
        AppCmd::MacPairState => {
            let cfg = config::load(&path)?;
            let state = match cfg.desktop.role {
                AppRole::Host if cfg.main_exists && cfg.kernel.jwt_secret.is_some() => "host",
                AppRole::Client if cfg.kernel.bridge.is_some() => "paired",
                _ => "unpaired",
            };
            println!("{state}");
            Ok(())
        }
        #[cfg(target_os = "macos")]
        AppCmd::MacStartHost => {
            config::prepare_mac_config(&path)?;
            let cfg = config::load(&path)?;
            if cfg.desktop.role == AppRole::Host {
                return Ok(());
            }
            let socket = ctl::socket_path(&cfg.desktop)?;
            let patch = serde_json::json!({"role":"host","onboarding":"language"});
            let req = Request::SettingsSet {
                patch: patch.clone(),
            };
            let response = match ctl::request_within(&socket, &req, OPEN_TIMEOUT).await {
                Ok(response) => response,
                Err(error) if is_not_running(&error) => {
                    app_core::setup::Setup::new(&cfg).settings_set(&patch)
                }
                Err(error) => return Err(error),
            };
            report(&response)
        }
        AppCmd::DevicePlugin => {
            use vynkor_sdk::Plugin;
            app_core::device::Device.run().await?;
            Ok(())
        }
        AppCmd::Open => {
            let cfg = config::load(&path)?;
            let socket = ctl::socket_path(&cfg.desktop)?;
            match ctl::request_within(&socket, &Request::OpenWindow, OPEN_TIMEOUT).await {
                Ok(resp) => report(&resp),
                // the menu entry runs `open`: with no app running it starts one
                Err(e) if is_not_running(&e) => {
                    info!(role = ?cfg.desktop.role, path = %cfg.path.display(), "config loaded");
                    run(cfg, true).await
                }
                Err(e) => {
                    eprintln!("{e:#}");
                    std::process::exit(1);
                }
            }
        }
        AppCmd::Join { name } => {
            let link = read_secret("pairing link")?;
            #[cfg(target_os = "macos")]
            {
                app_core::join::parse_link(&link)?;
                config::prepare_mac_config(&path)?;
            }
            let cfg = config::load(&path)?;
            let name = name.unwrap_or_else(|| "this computer".into());
            // a running app does it; otherwise it is saved for the next start
            let socket = ctl::socket_path(&cfg.desktop)?;
            let req = Request::Join {
                link: link.clone(),
                name: name.clone(),
            };
            let resp = match ctl::request_within(&socket, &req, JOIN_TIMEOUT).await {
                Ok(r) => r,
                // only a missing app is replaced by an in-process join: an app
                // that is there but failed or hangs must not be raced
                Err(e) if is_not_running(&e) => {
                    app_core::setup::Setup::new(&cfg)
                        .join(link.trim(), &name)
                        .await
                }
                Err(e) => {
                    eprintln!("{e:#}");
                    std::process::exit(1);
                }
            };
            report(&resp)
        }
        AppCmd::Ctl { cmd } => {
            let cfg = config::load(&path)?;
            run_ctl(cmd, &ctl::socket_path(&cfg.desktop)?).await
        }
        AppCmd::Theme { cmd } => run_theme(cmd).await,
        AppCmd::Look { cmd } => run_look(cmd),
        AppCmd::Block { cmd } => run_block(cmd, &path).await,
        AppCmd::Vyn { args } => run_vyn(&args, &path).await,
    }
}

/// how long a running app has to answer a request to open its window
const OPEN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
/// the host call inside a join takes up to 15 s
const JOIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

fn is_timeout(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<ctl::CtlError>(),
        Some(ctl::CtlError::TimedOut(_))
    )
}

fn is_not_running(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<ctl::CtlError>(),
        Some(ctl::CtlError::NotRunning(_))
    )
}

/// prints a ctl reply; an error reply exits 1
fn report(resp: &ipc_local::Response) -> Result<()> {
    let (out, failed) = ctl::render(resp);
    if failed {
        eprintln!("{out}");
        std::process::exit(1);
    }
    println!("{out}");
    Ok(())
}

async fn run_ctl(cmd: CtlCmd, socket: &std::path::Path) -> Result<()> {
    let req = match cmd {
        #[cfg(target_os = "macos")]
        CtlCmd::ShowWindow => Request::OpenWindow,
        CtlCmd::Store { cmd } => return run_store(cmd, socket).await,
        CtlCmd::Status => Request::Status,
        CtlCmd::Say { no_speak, text } => Request::Say {
            text: text.join(" "),
            speak: !no_speak,
        },
        CtlCmd::Chat { session, text } => Request::ChatSend {
            title: None,
            session_id: session,
            text: text.join(" "),
        },
        CtlCmd::Ptt { action } => match action {
            PttArg::Start => Request::Ptt { start: true },
            PttArg::Stop => Request::Ptt { start: false },
            PttArg::Toggle => Request::PttToggle,
            PttArg::Cancel => Request::PttCancel,
        },
        CtlCmd::Confirm { answer } => Request::Confirm {
            approve: answer == YesNo::Yes,
        },
        CtlCmd::Secret {
            cmd: SecretCmd::Set { name },
        } => Request::SecretSet {
            value: read_secret(&name)?,
            name,
        },
        CtlCmd::Devices { cmd } => cmd.map_or(Request::DeviceList, |c| c.request()),
        CtlCmd::Reconnect => Request::Reconnect,
        CtlCmd::Settings => Request::SettingsGet,
        CtlCmd::Restart => Request::Restart,
        CtlCmd::Update { action } => match action {
            None => Request::UpdateGet,
            Some(UpdateArg::Check) => Request::UpdateCheck,
            Some(UpdateArg::Install) => Request::UpdateInstall,
        },
        CtlCmd::AiTest => Request::AiTest,
        CtlCmd::Plugins { host, cmd } => {
            let scope = if host { "host" } else { "local" }.to_string();
            match cmd {
                None => Request::PluginList { scope },
                Some(PluginsCmd::Logs { id, lines }) => Request::PluginLogs { scope, id, lines },
                Some(PluginsCmd::Start { id }) => Request::PluginControl {
                    scope,
                    id,
                    action: "start".into(),
                },
                Some(PluginsCmd::Stop { id }) => Request::PluginControl {
                    scope,
                    id,
                    action: "stop".into(),
                },
                Some(PluginsCmd::Restart { id }) => Request::PluginControl {
                    scope,
                    id,
                    action: "restart".into(),
                },
            }
        }
        CtlCmd::History { cmd } => match cmd {
            HistoryCmd::List {
                limit,
                kind,
                before,
            } => Request::HistoryList {
                limit,
                kind: kind.map(|k| k.as_str().to_string()),
                before,
            },
            HistoryCmd::Show { id, last } => Request::HistoryShow { id, last },
            HistoryCmd::Search { limit, query } => Request::HistorySearch {
                query: query.join(" "),
                limit,
            },
            HistoryCmd::Delete { id } => Request::HistoryDelete { id },
            HistoryCmd::Review {
                review,
                accept,
                exclude,
                dismiss,
            } => match review {
                Some(review) if dismiss || !accept.is_empty() => Request::HistoryReviewApply {
                    review,
                    accept,
                    exclude,
                },
                _ => Request::HistoryReview,
            },
        },
    };
    let (out, failed) = match ctl::request(socket, &req).await {
        Ok(resp) => ctl::render(&resp),
        Err(e) => (format!("{e:#}"), true),
    };
    if failed {
        eprintln!("{out}");
        std::process::exit(1);
    }
    println!("{out}");
    Ok(())
}

fn finish(out: String, failed: bool) -> Result<()> {
    if failed {
        eprintln!("{out}");
        std::process::exit(1);
    }
    println!("{out}");
    Ok(())
}

async fn run_store(cmd: Option<StoreCmd>, socket: &std::path::Path) -> Result<()> {
    use std::io::IsTerminal;
    let (query, refresh) = match cmd {
        None => (String::new(), false),
        Some(StoreCmd::Search { query, refresh }) => (query.join(" "), refresh),
        Some(StoreCmd::Install { slug, yes }) => {
            let mut accept = Vec::new();
            loop {
                let req = Request::StoreInstall {
                    slug: slug.clone(),
                    accept: accept.clone(),
                };
                match ctl::request(socket, &req).await? {
                    Response::Consent { permissions, .. } if accept.is_empty() => {
                        let list = permissions.join(", ");
                        if !yes {
                            if !std::io::stdin().is_terminal() {
                                return finish(
                                    format!(
                                        "{slug} needs: {list}. Run again with --yes to grant them"
                                    ),
                                    true,
                                );
                            }
                            eprint!("{slug} needs: {list}. Grant? [y/N] ");
                            let mut line = String::new();
                            std::io::stdin().read_line(&mut line)?;
                            if !matches!(line.trim(), "y" | "Y" | "yes") {
                                return finish("nothing installed".into(), true);
                            }
                        }
                        accept = permissions;
                    }
                    resp => {
                        let (out, failed) = ctl::render(&resp);
                        return finish(out, failed);
                    }
                }
            }
        }
        Some(StoreCmd::Remove { slug }) => {
            let (out, failed) =
                ctl::render(&ctl::request(socket, &Request::StoreRemove { slug }).await?);
            return finish(out, failed);
        }
        Some(StoreCmd::Base) => {
            let (out, failed) = ctl::render(&ctl::request(socket, &Request::StoreBase).await?);
            return finish(out, failed);
        }
    };
    match ctl::request(socket, &Request::StoreList { refresh }).await? {
        Response::Store { items } => finish(app_core::store::render(&items, &query), false),
        resp => {
            let (out, failed) = ctl::render(&resp);
            finish(out, failed)
        }
    }
}

fn run_look(cmd: LookCmd) -> Result<()> {
    use app_core::look_cmd;
    let path = theme::config_look_path();
    match cmd {
        LookCmd::Set { key, value } => {
            look_cmd::set(&path, &key, &value)?;
            println!("look: {key} = {value} ({})", path.display());
        }
        LookCmd::Preset { name } => {
            look_cmd::preset(&path, &name)?;
            println!("look preset {name} ({})", path.display());
        }
        LookCmd::Show => print!("{}", look_cmd::show(&path)),
        LookCmd::History => {
            let files = theme::look_change::Files::new(path.clone(), theme::config_theme_path());
            print!("{}", look_cmd::history_text(&files));
        }
        LookCmd::Undo => {
            let files = theme::look_change::Files::new(path.clone(), theme::config_theme_path());
            match theme::look_change::undo_last(&files)? {
                Some(e) => println!("undone: {}", e.summary),
                None => println!("nothing to undo"),
            }
        }
        LookCmd::Reset => {
            if look_cmd::reset(&path)? {
                println!("look reset ({} removed)", path.display());
            } else {
                println!("look already reset (no {})", path.display());
            }
        }
    }
    Ok(())
}

/// feed the free blocks: poll their sources every 15 s (or at once after a
/// change, or when a plugin should be up) and send each block's inputs to the window. While it is open and shows a
/// player, look every few seconds and send only what changed
async fn run_blocks(
    link: AgentLink,
    hub: std::sync::Arc<UiHub>,
    samples: app_core::block_actions::Samples,
    refresher: app_core::block_poll::Refresher,
    main_config: std::path::PathBuf,
) {
    use app_core::block_poll::{tick, BlockInputs, LIVE_EVERY};
    const ROUND: std::time::Duration = std::time::Duration::from_secs(15);
    let files = refresher.files.clone();
    let poller = refresher.poller.clone();
    let changed = refresher.wake.clone();
    let mut every = tokio::time::interval(ROUND);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut installed: Option<std::collections::HashSet<String>> = None;
    let mut sent: std::collections::HashMap<String, BlockInputs> = Default::default();
    loop {
        let (live, starting) = poller
            .lock()
            .map_or((false, None), |p| (p.has_live(), p.starting()));
        let quick = hub.subscribers() > 0 && live;
        // a plugin that was not up yet: its widgets do not wait for the next round
        let again = starting.unwrap_or_else(std::time::Instant::now);
        let whole = tokio::select! {
            _ = every.tick() => true,
            _ = changed.notified() => true,
            _ = tokio::time::sleep(LIVE_EVERY), if quick => false,
            _ = tokio::time::sleep_until(again.into()), if starting.is_some() => false,
        };
        if !whole {
            for (id, inputs) in tick(&poller, &link, &files, installed.as_ref()).await {
                if sent.get(&id) != Some(&inputs) {
                    sent.insert(id.clone(), inputs.clone());
                    hub.publish(block_data(id, inputs));
                }
            }
            continue;
        }
        blocks::lang::follow(&files);
        platform::set_russian(blocks::lang::current() == blocks::lang::Lang::Ru);
        installed = config::load(&main_config)
            .ok()
            // a client's widgets ask the host, whose plugins are not known here
            .filter(|c| c.desktop.role == AppRole::Host)
            .map(|c| c.kernel.plugins.into_iter().map(|p| p.id).collect());
        sent.clear();
        for (id, inputs) in tick(&poller, &link, &files, installed.as_ref()).await {
            sent.insert(id.clone(), inputs.clone());
            hub.publish(block_data(id, inputs));
        }
        if let (Ok(p), Ok(mut s)) = (poller.lock(), samples.lock()) {
            for a in blocks::SOURCES {
                if let Some(v) = p.sample(a) {
                    s.insert(a.to_string(), v);
                }
            }
        }
    }
}

fn block_data(id: String, inputs: app_core::block_poll::BlockInputs) -> ipc_local::Event {
    ipc_local::Event::BlockData {
        id,
        values: inputs.values,
        error: inputs.error,
        loading: inputs.loading,
        missing: inputs.missing,
        access: inputs.access.name().into(),
    }
}

async fn run_block(cmd: BlockCmd, path: &std::path::Path) -> Result<()> {
    use app_core::block_actions::{add, list_text, presets_text, show_text};
    let files = theme::look_change::Files::config();
    blocks::lang::follow(&files);
    match cmd {
        BlockCmd::Presets => print!("{}", presets_text(&files)),
        BlockCmd::Add {
            preset,
            id,
            image,
            position,
        } => {
            let image = image.map(std::path::absolute).transpose()?;
            let id = id.unwrap_or_else(|| preset.clone());
            let e = add(
                &files,
                &preset,
                &id,
                position,
                image.as_deref(),
                "you",
                None,
            )
            .map_err(anyhow::Error::msg)?;
            println!("{} as {id} (undo: vynkor-desktop look undo)", e.summary);
        }
        BlockCmd::Refresh { id } => {
            let cfg = config::load(path)?;
            let socket = ctl::socket_path(&cfg.desktop)?;
            let resp =
                ctl::request_within(&socket, &Request::BlockRefresh { id }, OPEN_TIMEOUT).await?;
            return report(&resp);
        }
        BlockCmd::List => print!("{}", list_text(&files)),
        BlockCmd::Show { id } => print!("{}", show_text(&files, &id).map_err(anyhow::Error::msg)?),
        BlockCmd::Rm { id } => {
            let e = blocks::store::remove(
                &files,
                &id,
                "you",
                &app_core::block_actions::removed_text(&files, &id),
            )
            .map_err(anyhow::Error::msg)?;
            println!("{} (undo: vynkor-desktop look undo)", e.summary);
        }
    }
    Ok(())
}

async fn run_theme(cmd: ThemeCmd) -> Result<()> {
    use app_core::theme_cmd;
    let path = theme::config_theme_path();
    match cmd {
        ThemeCmd::Set {
            seed: Some(seed), ..
        } => {
            theme_cmd::set_seed(&path, &seed)?;
            println!("theme seed set to {seed} ({})", path.display());
        }
        ThemeCmd::Set {
            file: Some(file), ..
        } => {
            theme_cmd::set_file(&path, &file)?;
            println!("theme set from {} ({})", file.display(), path.display());
        }
        ThemeCmd::Set { .. } => {
            if theme_cmd::reset(&path)? {
                println!("theme reset ({} removed)", path.display());
            } else {
                println!("theme already reset (no {})", path.display());
            }
        }
        ThemeCmd::Show => {
            let appearance = theme::system_appearance().await;
            let out = theme_cmd::show(&path, appearance.as_ref());
            println!("{out}");
        }
    }
    Ok(())
}

/// from stdin, never argv: hidden when typed at a terminal, else one line
fn read_secret(name: &str) -> Result<String> {
    use std::io::IsTerminal;
    let value = if std::io::stdin().is_terminal() {
        rpassword::prompt_password(format!("value for {name}: "))?
    } else {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        line.trim_end_matches(['\r', '\n']).to_string()
    };
    if value.is_empty() {
        return Err(anyhow!("empty value, nothing stored"));
    }
    Ok(value)
}

/// started from the app menu there is no terminal: a popup too
fn tell_user(msg: &str) {
    use std::io::IsTerminal;
    eprintln!("{msg}");
    // on a Mac the launcher reads stderr and shows the message itself
    if cfg!(not(target_os = "macos")) && !std::io::stderr().is_terminal() {
        let _ = std::process::Command::new("notify-send")
            .args([
                "-a",
                "Vynkor",
                "-u",
                "critical",
                "Vynkor did not start",
                msg,
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

fn already_running_message(pid: Option<i32>, unit: Option<String>) -> String {
    let at = pid.map(|p| format!(" (pid {p})")).unwrap_or_default();
    let stop = match unit {
        Some(u) => format!("systemctl --user disable --now {u}"),
        None => "stop that process".into(),
    };
    format!(
        "another vynkor kernel is already running{at} — stop it ({stop}) \
         or point --config at a different instance"
    )
}

/// the systemd unit a process runs in, from its cgroup path
fn systemd_unit_of(pid: i32) -> Option<String> {
    let cg = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    unit_in_cgroup(&cg)
}

fn unit_in_cgroup(cg: &str) -> Option<String> {
    cg.lines()
        .filter_map(|l| l.rsplit(':').next())
        .flat_map(|path| path.rsplit('/'))
        .find(|seg| seg.ends_with(".service"))
        .map(str::to_string)
}

/// `window`: open the window once the app is up (started from the app menu)
async fn run(cfg: LoadedConfig, window: bool) -> Result<()> {
    let before = AfterRestart::take();
    let window = before.as_ref().map_or(window, |b| b.window);
    #[cfg(target_os = "macos")]
    anyhow::ensure!(
        (cfg.desktop.role == AppRole::Client && cfg.kernel.bridge.is_some())
            || (cfg.desktop.role == AppRole::Host
                && cfg.main_exists
                && cfg.kernel.jwt_secret.is_some()),
        "Open Vynkor.app to pair with a host or configure this Mac as a host."
    );
    // a clean installation: nothing was there to load
    #[cfg(not(target_os = "macos"))]
    let cfg = if cfg.main_exists {
        cfg
    } else {
        config::prepare_config(&cfg.path)?;
        config::load(&cfg.path)?
    };
    // before the kernel: a second app on the same socket must not start one
    let ctl_server = CtlServer::bind(&ctl::socket_path(&cfg.desktop)?)?;
    // the kernel reads the agent's settings once, so they come first
    let always = app_core::access::Always::default();
    let cfg = match app_core::access::sync(&cfg, &always) {
        Ok(false) => cfg,
        Ok(true) => config::load(&cfg.path)?,
        Err(e) => {
            warn!(error = %e, "the assistant's permissions were not updated");
            cfg
        }
    };
    let mut kernel = match KernelHandle::start(&cfg).await {
        Ok(k) => k,
        Err(e) => {
            if let Some(InstanceLockError::AlreadyRunning { pid }) = e.downcast_ref() {
                tell_user(&already_running_message(
                    *pid,
                    pid.and_then(systemd_unit_of),
                ));
                // exit() skips destructors: release the ctl socket first
                drop(ctl_server);
                std::process::exit(2);
            }
            return Err(e);
        }
    };
    info!(socket = %kernel.socket_path, "kernel ready");
    if cfg.desktop.role == AppRole::Host {
        tokio::task::spawn_blocking(app_core::devices::resume_external_relay);
    }
    let kcfg = kernel_config(&cfg);
    let link = AgentLink::spawn(
        kernel.socket_path.clone(),
        LinkAuth::from_kernel(&kcfg),
        kernel.status.clone(),
    );
    let hub = std::sync::Arc::new(UiHub::new());
    if let Some(b) = before {
        hub.set_ui_state(b.ui_state);
    }
    // the last answer of each block source, shown to the assistant by block_sources
    let samples: app_core::block_actions::Samples = Default::default();
    // feeds the blocks; woken at once after the assistant changes a block, on
    // a refresh request and on SIGUSR1
    let refresher = app_core::block_poll::Refresher::new(theme::look_change::Files::config());
    tokio::spawn(run_blocks(
        link.clone(),
        hub.clone(),
        samples.clone(),
        refresher.clone(),
        cfg.path.clone(),
    ));
    {
        let refresher = refresher.clone();
        tokio::spawn(async move {
            use tokio::signal::unix::{signal, SignalKind};
            let Ok(mut usr1) = signal(SignalKind::user_defined1()) else {
                warn!("SIGUSR1 block refresh disabled");
                return;
            };
            while usr1.recv().await.is_some() {
                info!("SIGUSR1: refreshing free blocks");
                let _ = refresher.refresh(None);
            }
        });
    }
    // the settings come up after the link; until then their actions say so
    let settings: std::sync::Arc<std::sync::OnceLock<std::sync::Arc<app_core::setup::Setup>>> =
        Default::default();
    {
        // the assistant's look actions: files change, the watcher repaints, the window
        // shows «Undo»
        let hub = hub.clone();
        let samples = samples.clone();
        let refresher = refresher.clone();
        let files = theme::look_change::Files::config();
        let main_config = cfg.path.clone();
        let settings = settings.clone();
        link.on_action(move |caller, action, params| {
            use app_core::look_actions::Notice;
            if app_core::settings_actions::ACTIONS.contains(&action) {
                let setup = settings.get().ok_or("the desktop app is still starting")?;
                let (reply, changed) =
                    app_core::settings_actions::handle(setup, caller, action, params)?;
                if let Some(e) = changed {
                    hub.publish(app_core::settings_actions::event(e, false));
                }
                return serde_json::to_vec(&reply).map_err(|e| e.to_string());
            }
            blocks::lang::follow(&files);
            let (mut reply, notice) = if action.starts_with("block_") {
                let samples = samples.clone();
                let out = app_core::block_actions::handle(&files, action, params, &move |a| {
                    samples.lock().ok()?.get(a).cloned()
                })?;
                if action == app_core::block_actions::BLOCK_REFRESH {
                    let id = out.0["id"].as_str().map(str::to_string);
                    refresher.refresh(id.as_deref())?;
                } else {
                    refresher.wake.notify_one();
                }
                out
            } else {
                app_core::look_actions::handle(&files, action, params)?
            };
            app_core::block_actions::note_plugins(&files, action, params, &mut reply, &|id| {
                // unknown (a client, a broken file) is no reason to call it missing
                config::load(&main_config).map_or(true, |c| {
                    c.desktop.role == AppRole::Client || c.kernel.plugins.iter().any(|p| p.id == id)
                })
            });
            if let Some(n) = notice {
                let (e, undone) = match n {
                    Notice::Changed(e) => (e, false),
                    Notice::Undone(e) => (e, true),
                };
                hub.publish(ipc_local::Event::Look {
                    id: e.id,
                    summary: e.summary,
                    undone,
                });
            }
            serde_json::to_vec(&reply).map_err(|e| e.to_string())
        });
    }

    *link.always().lock().unwrap_or_else(|e| e.into_inner()) =
        std::mem::take(&mut *always.lock().unwrap_or_else(|e| e.into_inner()));
    let always = link.always();

    let platform = platform::native();
    let notifier: app_core::history::sync::Notifier = {
        let platform = platform.clone();
        std::sync::Arc::new(move |title: &str, body: &str| platform.notify(title, body, false))
    };

    // host: ctl history asks the local chats; client: a local copy of the host's.
    // The copy is a cache: if it cannot be opened the app runs without it.
    let history = if cfg.desktop.role == AppRole::Client {
        tokio::spawn(
            app_core::host_notices::HostNotices::open(
                kcfg.data_dir.join("desktop/host-notices.json"),
                &status::bridge_host(&kcfg),
            )
            .run(link.clone(), kernel.status.clone(), notifier.clone()),
        );
        match HistoryStore::open_or_recreate(&kcfg.data_dir.join("desktop/chats.db")) {
            Ok(store) => {
                let store = std::sync::Arc::new(store);
                let sync = Syncer::spawn(
                    link.clone(),
                    store.clone(),
                    kernel.status.clone(),
                    notifier.clone(),
                );
                Some(Source::Copy {
                    store,
                    sync,
                    link: link.clone(),
                })
            }
            Err(e) => {
                warn!(error = %format!("{e:#}"), "chat history copy disabled");
                None
            }
        }
    } else {
        // no copy to carry the review marker: the process remembers it
        app_core::history::sync::spawn_host_watch(
            link.clone(),
            notifier,
            std::time::Duration::from_secs(300),
        );
        Some(Source::Host(link.clone()))
    };

    // before the first status text and the first notification
    blocks::lang::follow(&theme::look_change::Files::config());
    platform::set_russian(blocks::lang::current() == blocks::lang::Lang::Ru);
    let mut tray = platform.tray_events();
    if let Some(e) = &cfg.local_error {
        platform.notify("Vynkor", e, true);
    }
    let role = cfg.desktop.role;
    let plugin_ids: Vec<String> = kcfg.plugins.iter().map(|p| p.id.clone()).collect();
    if let Some(w) = status::host_plugins_warning(role, &plugin_ids) {
        warn!("{w}");
        // the first-run wizard is about to install them
        if app_core::config::onboarding_step(&cfg) == "done" {
            platform.notify("Vynkor", &w, false);
        }
    }
    let host = status::bridge_host(&kcfg);
    let first = diagnose(
        role,
        &kernel.status.borrow(),
        &host,
        &LocalFacts {
            tailscale_up: false,
        },
    );
    let (state_tx, state) = watch::channel(first);
    // run_status ends at once in host role (no bridge, so its status sender is
    // gone); the tray lives as long as `platform`, so main keeps it to the end
    tokio::spawn(status::run_status(
        role,
        host,
        kernel.status.clone(),
        platform.clone(),
        state_tx,
    ));
    let block_link = link.clone();
    let (voice_input, voice_input_rx) = watch::channel(app_core::config::voice_input(&cfg));
    let (assistants, assistants_rx) = watch::channel(cfg.desktop.assistants.clone());
    let ears = std::sync::Arc::new(watch::channel(app_core::ears::EarsState::Off).0);
    let voice = voice::start(
        voice_input_rx,
        voice::models_root(&kcfg),
        link,
        platform.clone(),
        app_core::ears::Names {
            assistants: assistants_rx,
            state: ears.clone(),
            config: cfg.path.clone(),
            reload: kernel.reload.clone(),
            no_beep: {
                let hub = hub.clone();
                std::sync::Arc::new(move || {
                    let quiet = matches!(
                        theme::look::read_look(&theme::config_look_path()),
                        theme::look::LookState::Valid(f) if f.sounds == Some(false)
                    );
                    hub.subscribers() > 0 || quiet
                })
            },
        },
    );
    tokio::spawn(status::run_tray(
        platform.clone(),
        state.clone(),
        voice.status_watch(),
    ));
    // no hotkey is not fatal: ctl still drives the app
    let (trigger, trigger_rx) = watch::channel(cfg.desktop.hotkey.trigger().to_string());
    let toggle = ["ctl", "--config"]
        .map(String::from)
        .into_iter()
        .chain([
            std::path::absolute(&cfg.path)
                .unwrap_or_else(|_| cfg.path.clone())
                .to_string_lossy()
                .into_owned(),
            "ptt".into(),
            "toggle".into(),
        ])
        .collect();
    let hotkey = platform.hotkey(trigger_rx, toggle);
    tokio::spawn(ptt::run(hotkey.events, voice.clone()));
    let plugins = std::sync::Arc::new(app_core::plugins_api::KernelPlugins::new(
        std::sync::Arc::new(LoadedConfig {
            path: cfg.path.clone(),
            kernel: cfg.kernel.clone(),
            desktop: cfg.desktop.clone(),
            local: cfg.local.clone(),
            local_error: cfg.local_error.clone(),
            main_exists: cfg.main_exists,
        }),
    ));
    let setup = app_core::setup::Setup::new(&cfg)
        .with_always(always)
        .with_plugins(plugins.clone())
        .with_plugins_reload(kernel.reload.clone())
        .with_hotkey(trigger, hotkey.status)
        .with_voice(voice_input)
        .with_assistants(assistants, ears.subscribe());
    let updater = {
        let platform = platform.clone();
        std::sync::Arc::new(app_core::updates::Updater::new(
            &kcfg.data_dir.join("desktop"),
            setup.restart_signal(),
            move |version| {
                platform.notify(
                    "Vynkor",
                    &blocks::lang::current()
                        .pick(
                            "Vynkor {} is ready. Open Vynkor to install it.",
                            "Vynkor {} готов. Откройте Vynkor, чтобы установить.",
                        )
                        .replace("{}", version),
                    false,
                )
            },
        ))
    };
    tokio::spawn(updater.clone().run());
    {
        let (hub, wake, updater) = (hub.clone(), refresher.wake.clone(), updater.clone());
        tokio::spawn(app_core::widgets::run(
            theme::look_change::Files::config(),
            move || updater.auto(),
            move |e| {
                hub.publish(ipc_local::Event::Look {
                    id: e.id,
                    summary: e.summary,
                    undone: false,
                });
                wake.notify_one();
            },
        ));
    }
    let setup = std::sync::Arc::new(setup.with_updater(updater.clone()));
    let _ = settings.set(setup.clone());
    let socket = ctl::socket_path(&cfg.desktop)?;
    let ui = std::sync::Arc::new(UiProcess::new(
        locate_ui_binary(cfg.desktop.ui_binary.as_deref()),
        socket,
    ));
    tokio::spawn(ui_events::run_state(
        hub.clone(),
        state.clone(),
        voice.status_watch(),
        voice.replies_watch(),
        setup.state_watch(),
    ));
    {
        let (hub, mut learned) = (hub.clone(), voice.link().learned());
        tokio::spawn(async move {
            use tokio::sync::broadcast::error::RecvError;
            loop {
                match learned.recv().await {
                    Ok(facts) => hub.publish(ipc_local::Event::Remembered { facts }),
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => return,
                }
            }
        });
    }
    tokio::spawn(ui_events::run_levels(
        hub.clone(),
        std::sync::Arc::new(voice.clone()),
    ));
    let mut ctl_server = ctl_server
        .with_hub(hub.clone())
        .with_opener(ui.clone())
        .with_plugins(plugins)
        .with_setup(setup.clone())
        .with_blocks(ctl::BlockCtl {
            link: block_link,
            files: theme::look_change::Files::config(),
            refresher,
        });
    if role == AppRole::Client {
        ctl_server = ctl_server.with_reconnect(kernel.retry.clone());
    }
    // devices are managed where they are paired: on the host
    if role == AppRole::Host {
        if let Some(d) = Devices::open(&kcfg) {
            let relay = std::sync::Arc::new(app_core::relay::Relay::new(&kcfg));
            tokio::spawn(relay.clone().run());
            let devices = std::sync::Arc::new(d.with_relay(relay));
            ctl_server = ctl_server.with_devices(devices.clone());
            tokio::spawn(app_core::account::listen_for_phones(
                kcfg.data_dir.clone(),
                devices,
            ));
        }
    }
    let ctl_task = tokio::spawn(
        match history {
            Some(h) => ctl_server.with_history(h),
            None => ctl_server,
        }
        .serve(state, voice),
    );

    // a window that has setup to finish opens by itself
    if window || app_core::config::onboarding_step(&cfg) != "done" {
        let (ui, hub) = (ui.clone(), hub.clone());
        tokio::spawn(async move {
            if let Err(e) = ui.open(&hub).await {
                warn!(error = %format!("{e:#}"), "cannot open the setup window");
            }
        });
    }
    {
        let (ui, hub) = (ui.clone(), hub.clone());
        tokio::spawn(async move { ui.keep(&hub).await });
    }
    let restart = setup.restart_signal();
    let mut restarting = false;
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! {
            r = kernel.exited() => {
                return r.and(Err(anyhow!("kernel stopped on its own")));
            }
            _ = restart.notified() => { info!("restart requested, stopping"); restarting = true; break }
            _ = tokio::signal::ctrl_c() => { info!("interrupt, stopping"); break }
            _ = term.recv() => { info!("terminated, stopping"); break }
            Some(ev) = tray.recv() => match ev {
                TrayEvent::Quit => { info!("quit from the tray, stopping"); break }
                TrayEvent::Open => {
                    let (ui, hub, platform) = (ui.clone(), hub.clone(), platform.clone());
                    tokio::spawn(async move {
                        if let Err(e) = ui.open(&hub).await {
                            warn!(error = %format!("{e:#}"), "cannot open the window");
                            platform.notify("Vynkor", &format!("{e:#}"), false);
                        }
                    });
                }
            },
        }
    }
    // first, so nobody looks at a window that lost its app
    let had_window = ui.stop().await;
    // drops the server: the ctl socket file goes with it
    ctl_task.abort();
    let _ = ctl_task.await;
    let stopped = kernel.stop().await;
    if restarting {
        if let Err(e) = &stopped {
            warn!(error = %format!("{e:#}"), "kernel did not stop cleanly, restarting anyway");
        }
        // start over with what was saved; only returns when exec failed
        let err = reexec(
            updater.relaunch(),
            &AfterRestart {
                window: had_window,
                ui_state: hub.ui_state(),
            },
        );
        warn!(error = %format!("{err:#}"), "restart failed");
        platform.notify(
            "Vynkor",
            &blocks::lang::current().fill(
                "Vynkor could not restart: {}",
                "Vynkor не смог перезапуститься: {}",
                &format!("{err:#}"),
            ),
            true,
        );
        drop(platform);
        return Err(err);
    }
    drop(platform);
    stopped
}

/// what the app hands to itself over a restart
#[derive(serde::Serialize, serde::Deserialize)]
struct AfterRestart {
    /// a window was open, so open one again
    window: bool,
    ui_state: serde_json::Value,
}

impl AfterRestart {
    const ENV: &'static str = "VYNKOR_AFTER_RESTART";

    /// None on a normal start
    fn take() -> Option<AfterRestart> {
        let v = std::env::var(Self::ENV).ok()?;
        // plugins and the window must not inherit it
        std::env::remove_var(Self::ENV);
        serde_json::from_str(&v).ok()
    }
}

/// after a package update Linux names the running program `/path/app (deleted)`; the
/// new one lies at `/path/app`
fn without_deleted_mark(exe: std::path::PathBuf) -> std::path::PathBuf {
    match exe.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(path) if !exe.exists() => path.into(),
        _ => exe,
    }
}

/// replaces this process with a fresh one on the same arguments, or with
/// `program` after an update; only returns on failure
fn reexec(program: Option<std::path::PathBuf>, after: &AfterRestart) -> anyhow::Error {
    use std::os::unix::process::CommandExt;
    let exe = match program.map_or_else(std::env::current_exe, Ok) {
        Ok(e) => without_deleted_mark(e),
        Err(e) => return anyhow!("cannot find myself to restart: {e}"),
    };
    let err = std::process::Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env(
            AfterRestart::ENV,
            serde_json::to_string(after).unwrap_or_default(),
        )
        .exec();
    anyhow!("cannot restart: {err}")
}

async fn run_vyn(args: &[String], path: &std::path::Path) -> Result<()> {
    let cfg_str = path.to_string_lossy().into_owned();
    match cli::parse_kernel_cmd(args, &cfg_str)? {
        Commands::Plugin { cmd, token, .. } => {
            let cfg = vynkor::utils::config::load_config(&cfg_str)?;
            let token = token.or_else(|| std::env::var("VYN_JWT_TOKEN").ok());
            let cert = vynkor::utils::config::effective_tls_cert_path(&cfg);
            plugin::handle(
                cmd,
                cfg.port,
                token.as_deref(),
                cfg.tls,
                cert.as_deref(),
                &cfg_str,
            )
            .await
        }
        Commands::Devices { token, .. } => {
            let cfg = vynkor::utils::config::load_config(&cfg_str)?;
            let token = token.or_else(|| std::env::var("VYN_JWT_TOKEN").ok());
            let cert = vynkor::utils::config::effective_tls_cert_path(&cfg);
            devices::handle(cfg.port, cfg.tls, cert.as_deref(), token.as_deref()).await
        }
        Commands::Token { cmd, .. } => token::handle(cmd, &cfg_str).await,
        Commands::Device { cmd, .. } => device::handle(cmd, &cfg_str).await,
        Commands::Tls { cmd, .. } => tls::handle(cmd, &cfg_str),
        _ => unreachable!("parse_kernel_cmd only returns library-backed commands"),
    }
}

#[cfg(test)]
mod start_error_tests {
    use super::*;

    #[test]
    fn homebrew_goes_last_and_once() {
        let p = with_homebrew("/usr/bin:/bin:/usr/sbin");
        assert_eq!(
            p,
            "/usr/bin:/bin:/usr/sbin:/opt/homebrew/bin:/usr/local/bin"
        );
        assert_eq!(with_homebrew(&p), p);
    }

    #[test]
    fn a_restart_after_an_update_starts_the_new_program() {
        let new = without_deleted_mark("/opt/no/such/vynkor-desktop (deleted)".into());
        assert_eq!(new, std::path::Path::new("/opt/no/such/vynkor-desktop"));
        let me = std::env::current_exe().unwrap();
        assert_eq!(without_deleted_mark(me.clone()), me);
    }

    #[test]
    fn the_unit_comes_from_the_cgroup_path() {
        let cg = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/vyn-client.service\n";
        assert_eq!(unit_in_cgroup(cg).as_deref(), Some("vyn-client.service"));
        let shell = "0::/user.slice/user-1000.slice/session-2.scope\n";
        assert_eq!(unit_in_cgroup(shell), None);
    }

    #[test]
    fn the_message_names_the_unit_to_stop() {
        let m = already_running_message(Some(7), Some("vyn-client.service".into()));
        assert!(m.contains("(pid 7)"), "{m}");
        assert!(
            m.contains("systemctl --user disable --now vyn-client.service"),
            "{m}"
        );
        let m = already_running_message(None, None);
        assert!(m.contains("stop that process"), "{m}");
    }
}
