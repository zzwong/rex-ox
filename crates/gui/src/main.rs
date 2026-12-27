//! rex-gui: a desktop client for Rex.

mod a11y;
mod about;
mod actions;
mod activation;
mod activity;
mod activity_panel;
mod anything;
mod askpass;
mod attachments;
mod attention;
mod autobalance;
mod badge;
mod block_view;
mod bounds;
mod chrome;
mod closing;
mod commands;
mod contextmenu;
mod contrast;
mod copy_keys;
mod desktop_a11y;
mod desktop_text;
mod desktop_theme;
mod diagnostics;
mod diagnostics_window;
mod dirs;
mod drag_resize;
mod find;
mod float_resize;
mod float_shelf;
mod folder_io;
mod forward;
mod fuzzy;
mod ghostty_config;
mod global_shortcut;
mod glyphs;
mod gsettings;
mod header;
mod hints;
mod history;
mod home_sync;
mod host_link;
mod host_picker;
mod hover_focus;
mod icons;
mod images;
mod integrations;
mod keybind;
mod keycaps;
mod keymap;
mod keys;
mod kinetic;
mod known_agents;
mod last_session;
mod launch_request;
mod link_hint;
mod links;
mod marks;
mod match_paint;
mod motion;
mod notify;
mod onboarding;
mod open_download;
mod palette;
mod pane_decor;
mod popover;
mod program_gallery;
mod qr;
mod quick_terminal;
mod raised_robot;
mod remote;
mod rename;
mod resize_preview;
mod scrollbar_style;
mod scrollbars;
mod selection_paint;
mod server_keymap;
mod server_restart;
mod server_start;
mod setting_actions;
mod settings;
mod settings_window;
mod shell_command;
mod shell_roles;
mod sidebar;
mod sidebar_hosts;
mod sidebar_ssh;
mod split;
mod sprites;
mod stage;
mod startup;
mod status_motion;
mod switcher;
mod tab_card;
#[cfg(any(test, feature = "terminal-bench"))]
mod tab_drop_trace;
mod tab_menu;
mod tab_status;
mod tab_status_card;
mod tab_status_tree;
mod tailnet;
mod term;
#[cfg(feature = "terminal-bench")]
mod terminal_bench;
mod terminal_icons;
mod text_field_chrome;
mod theme;
mod themes;
mod toolbar;
mod toolbar_menu;
mod tooltip;
mod trusted_links;
mod typeset;
mod updates;
mod window_open;
mod workspace;

use std::{cell::Cell, process::ExitCode, rc::Rc};

use anyhow::{Result, bail};
use rex_core::{copy_mode as copymode, server};

pub(crate) const DESKTOP_APP_ID: &str = "io.github.zzwong.RexOx";
pub(crate) const DESKTOP_APP_NAME: &str = "Rex Ox";
pub(crate) const ABOUT_REX_OX: &str = "About Rex Ox";
pub(crate) const QUIT_REX_OX: &str = "Quit Rex Ox";
pub(crate) const REX_OX_DIAGNOSTICS: &str = "Rex Ox Diagnostics";
pub(crate) const RESTART_REX_OX: &str = "Restart Rex Ox";

const USAGE: &str = "\
usage: rex-gui [--new-process] [-S SERVER] [SESSION]
       rex-gui [--dir=FOLDER] [--title=TITLE] [--app-id=ID] [--hold] [-e COMMAND [ARGUMENT...]]
       rex-gui --settings [SECTION]
       rex-gui --version

With no arguments or server override, raises the last focused workspace
on this desktop and profile, if one is open. --new-process always opens a
separate process and opts it out of desktop relaunch activation.
With Settings > General > Show window on launch off, a bare launch can
start in the background. Launch again to open the workspace.
A new window opens on the named session (label, ID, or ID suffix) or tries
the host and session last on screen. Settings > General > Reopen the last
session on launch turns the reopening off.

-e, --dir, --title and --app-id open a new window on a new session on This Computer,
in a separate process. -e runs COMMAND in the first terminal. Everything
after -e belongs to the command. Put --hold before -e to keep the pane
open after COMMAND exits. The terminal starts in FOLDER, or with -e in
the current folder. --title names the session. --app-id sets the Wayland
app ID or X11 class for this window.
--dir, --title and --app-id also take their value as the next argument.

--settings opens standalone Settings instead of a workspace, defaulting to
General; for example, rex-gui --settings themes. Also accepts --settings=SECTION.
-S, --server, and --socket select the server.
SERVER is a socket path, unix://PATH, or a host such as rex.your-tailnet.ts.net,
reached over HTTPS (http://HOST:PORT for plain HTTP), or
ssh://[USER@]HOST[:PORT][/SOCKET], reached through ssh. It defaults to
$REX_SERVER, then $REX_SOCKET, then This Computer's socket:
$REX_RUNTIME_DIR/server.sock when absolute, else /run/user/$UID/rex/server.sock. A SERVER
given is used even when the last session was elsewhere; if it is the last
session's host, that session opens.

REX_GUI_MOTION=snappy|natural|off picks how things move.
REX_GUI_OPEN_LOG=PATH appends links to PATH instead of opening them.
REX_GUI_BOUNDS=PATH appends the bounds of named controls to PATH as they move,
for tools/lab/smoke.py.";

fn main() -> Result<ExitCode> {
    // SAFETY: No other threads exist at entry to main.
    let activation_token = unsafe { startup::take_activation_token() };

    // ssh runs this program to ask a question, with the question as its
    // argument; the answer goes to stdout.
    if std::env::var_os(rex_core::ssh::ASKPASS_SOCKET_ENV).is_some()
        && let Some(prompt) = std::env::args().nth(1)
    {
        match rex_core::ssh::ask(&prompt) {
            Some(answer) => {
                println!("{answer}");
                return Ok(ExitCode::SUCCESS);
            }
            None => return Ok(ExitCode::FAILURE),
        }
    }
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if let [mode, parent] = args.as_slice()
        && mode == updates::restart::SUPERVISOR
    {
        updates::restart::supervise(parent)?;
        return Ok(ExitCode::SUCCESS);
    }
    let restore = args == [updates::restart::RESTORE_CHILD];
    let restarted = restore || args == [updates::restart::CHILD];
    if restarted {
        args.clear();
    }
    let repeatable = startup::repeatable(&args, |key| std::env::var_os(key));
    let bare = !restarted && startup::bare(&args, |key| std::env::var_os(key));
    let Cli { mut explicit_server, new_process, target, settings_section, launch } =
        match parse_args(args, server::env_server())? {
            Parsed::Help => {
                println!("{USAGE}");
                return Ok(ExitCode::SUCCESS);
            }
            Parsed::Version => {
                println!(
                    "{} {} {}",
                    rex_core::version::report("rex-gui", &rex_core::build_version!()),
                    updates::restart::CAPABILITY,
                    updates::restart::QUIET
                );
                return Ok(ExitCode::SUCCESS);
            }
            Parsed::Run(cli) => cli,
        };

    let (targets, inherited, recovered, quiet) = if restore {
        let handoff = updates::restart::child_targets()?;
        (Some(handoff.windows), handoff.reservation, handoff.recovered, handoff.quiet)
    } else {
        (None, None, None, false)
    };
    // Register before activation, including launches that never publish a workspace.
    let presence = updates::presence::Presence::register(inherited)?;

    if std::env::var_os("REX_GUI_PROGRAM_GALLERY").is_some_and(|value| value == "1") {
        // SAFETY: No threads have started, so the platform can take WAYLAND_SOCKET.
        let platform = unsafe { gpui_linux::current_platform_with_startup_token(false, activation_token) };
        return Ok(program_gallery::run(gpui_kit::Application::with_platform(platform)));
    }

    let scope = if new_process || settings_section.is_some() || launch.is_requested() {
        None
    } else {
        activation::Scope::for_launch(bare || restarted)?
    };
    let gate = if restarted {
        let inherited = updates::restart::child_startup_gate()?;
        match scope.as_ref() {
            Some(scope) => Some(scope.lock_only(inherited)?),
            None if inherited.is_none() => None,
            None => bail!("restart profile changed"),
        }
    } else if let Some(scope) = scope.as_ref().filter(|_| bare) {
        let Some(gate) = scope.elect(activation_token.as_deref())? else { return Ok(ExitCode::SUCCESS) };
        Some(gate)
    } else {
        None
    };

    if let Some(path) = settings::Settings::settings_path()
        && let Err(err) = settings::Settings::migrate_script_questions(&path)
    {
        eprintln!("rex-gui: could not migrate script question permissions: {err}");
    }

    let settings = settings::Settings::load();
    let default_local = server::local_socket();
    let env_socket = std::env::var("REX_SOCKET").ok();
    let local_server = launch_local_server(&settings, env_socket.as_deref(), &default_local).to_owned();
    let launch = launch_shell(launch, &mut explicit_server, &local_server, std::env::current_dir)?;
    let remote_control_migrated = settings::Settings::settings_path().is_some_and(|path| {
        settings::remote_control::migrate(&path, &local_server).unwrap_or_else(|err| {
            eprintln!("rex-gui: could not migrate Remote Control grants: {err}");
            false
        })
    });

    #[cfg(feature = "terminal-bench-atlas")]
    terminal_bench::install_atlas_observer();

    let background = startup::background(bare, gate.is_some(), settings.show_window_on_launch, remote_control_migrated);
    // A later launch supplies its own gesture, including when Quick Terminal opens first.
    let activation_token = activation_token.filter(|_| !background);
    // The platform also takes any inherited WAYLAND_SOCKET before starting its threads.
    // SAFETY: Neither the Tokio runtime nor any other threads have started.
    let (platform, pane_clipboard) =
        unsafe { gpui_linux::current_platform_with_pane_clipboard(false, activation_token) };
    if platform.text_system().last_resort_font_id(&gpui_kit::Font::default()).is_none() {
        bail!("no usable font is installed; install one, such as DejaVu Sans, and start rex-gui again");
    }
    terminal_icons::install(&*platform.text_system());
    let platform: Rc<dyn gpui_kit::Platform> = if quiet {
        Rc::new(updates::restart::quiet::RestorePlatform(platform, Cell::new(targets.as_ref().map_or(0, Vec::len))))
    } else {
        platform
    };
    let application = gpui_kit::Application::with_platform(platform.clone());

    // The network side runs on tokio; GPUI runs its own executor on the
    // main thread and talks to it through channels.
    let rt =
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("rex-net").enable_all().build()?;
    let handle = rt.handle().clone();
    if settings_section.is_none() {
        attention::initialize();
    }
    let (desired, badge_shutdown) = if settings_section.is_none() {
        let (desired, updates) = tokio::sync::watch::channel(0);
        let (shutdown, quitting) = tokio::sync::oneshot::channel();
        let worker = rt.spawn(badge::run_publisher(updates, quitting));
        (Some(desired), Some((shutdown, worker)))
    } else {
        (None, None)
    };

    let (_theme_reader, desktop_theme) = desktop_theme::start();
    let exit_code = Rc::new(Cell::new(ExitCode::SUCCESS));
    let launch_exit_code = exit_code.clone();
    let restart = updates::restart::Restart::default();
    let in_app_restart = restart.clone();
    let in_app_presence = presence.clone();
    application.with_assets(icons::AppIcons).run(move |cx| {
        gpui_kit::init(cx);
        scrollbars::install(cx);
        cx.set_global(in_app_presence);
        in_app_restart.install(repeatable, cx);
        desktop_theme.install(cx);
        desktop_a11y::install(&handle, cx);
        workspace::install_pane_clipboard(pane_clipboard, cx);
        workspace::bind_keys(cx);
        // The SSH Agent palette may open before the first frame; find the
        // documented sockets off the UI thread now rather than on its click.
        known_agents::refresh_async();
        if let Some(asks) = askpass::listen(&handle) {
            askpass::route(asks, cx);
        }
        rex_core::ssh::set_no_server_hint("Start it from Settings > Server");
        let initial_settings = settings::Settings::load();
        kinetic::configure(initial_settings.scroll_momentum, cx);
        cx.intercept_keystrokes(|_, _, cx| kinetic::interrupt(cx)).detach();
        if let Some(section) = settings_section {
            scrollbars::follow_motion(initial_settings.animation_style, cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let server = explicit_server.unwrap_or(default_local);
            let report = diagnostics::local(&server, false, true);
            match settings_window::open_window(section, initial_settings, Some(server), local_server, report, cx) {
                Ok(window) if remote_control_migrated => {
                    let _ = window.update(cx, |sw, _, cx| sw.toast(settings::remote_control::MIGRATION_NOTICE, cx));
                }
                Ok(_) => {}
                Err(error) => window_open::fail_launch("Settings", &error, &launch_exit_code, cx),
            }
            return;
        }
        if let Some(desired) = desired {
            badge::BadgeController::install(desired, cx);
            attention::watch(cx);
        }
        updates::idle::install(cx);
        quick_terminal::install(&handle, local_server.clone(), cx);
        global_shortcut::install(&handle, cx);
        desktop_text::install(&handle, cx);
        // Closing the source during a transfer can leave no windows until its reply arrives.
        cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
        activation::install(scope, Some(platform), cx);
        let launches = if background && !initial_settings.show_window_on_launch {
            if let Err(error) = activation::background::wait(&handle, local_server.clone(), cx) {
                eprintln!("rex-gui: could not start in the background: {error:#}. Try --new-process.");
                window_open::exit_failed_launch(&launch_exit_code, cx);
                return;
            }
            Vec::new()
        } else if let Some(targets) = targets {
            targets
                .into_iter()
                .map(|target| last_session::Launch {
                    // An unresolved slot opens a recovery surface, never a local attach.
                    server: target.resolve(&initial_settings, &local_server).unwrap_or_default(),
                    opening: workspace::Opening::Restart(target),
                })
                .collect::<Vec<_>>()
        } else {
            let has_settings = settings::Settings::file_exists();
            let last = has_settings.then(last_session::load).flatten();
            vec![match launch {
                Some(shell) => last_session::Launch {
                    server: local_server.clone(),
                    opening: workspace::Opening::NewSession(Box::new(shell)),
                },
                None => last_session::launch(
                    explicit_server.as_deref(),
                    target,
                    last.as_ref(),
                    &default_local,
                    &initial_settings,
                    has_settings,
                ),
            }]
        };
        let expected = launches.len();
        let publication =
            if gate.is_some() { activation::Publication::Required } else { activation::Publication::BestEffort };
        let opened = launches.into_iter().try_for_each(|last_session::Launch { server, opening }| {
            let started_via_cli_server = explicit_server.is_some()
                && !(server::is_local(&server) && server::same_server(&server, &local_server));
            workspace::open_workspace(
                handle.clone(),
                local_server.clone(),
                server,
                opening,
                started_via_cli_server,
                publication,
                cx,
            )
        });
        drop(gate);
        if let Err(error) = opened {
            if error.is::<activation::Unpublished>() {
                eprintln!("rex-gui: {error:#}");
                window_open::exit_failed_launch(&launch_exit_code, cx);
            } else {
                window_open::fail_launch("the workspace window", &error, &launch_exit_code, cx);
            }
            return;
        }
        if restarted {
            updates::restart::ready(expected, cx);
            if let Some(version) = recovered {
                updates::writer::recovered(version, cx);
            }
        }
        updates::notice::start(&initial_settings, &handle, cx);
        // The local notification watcher signs in even when no workspace can open.
        notify::Notifier::install(&handle, local_server, &initial_settings, cx);
        if remote_control_migrated && let Some(window) = workspace::workspace_windows(cx).first() {
            let _ = window.update(cx, |ws, _, cx| {
                ws.show_remote_control_notice(settings::remote_control::MIGRATION_NOTICE.into(), cx)
            });
        }
        cx.on_window_closed(|cx, _| {
            badge::refresh_badge(cx);
            workspace::quit_if_idle(cx);
        })
        .detach();
        if !quiet && expected != 0 {
            cx.activate(true);
        }
    });
    // Release retained sockets without holding up quit for a pending login.
    // SSH also exits with its runtime thread, including on abrupt shutdown.
    rt.block_on(async {
        if let Some((shutdown, worker)) = badge_shutdown {
            attention::finish();
            let _ = shutdown.send(());
            let _ = tokio::time::timeout(std::time::Duration::from_millis(500), worker).await;
        }
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), rex_core::ssh::close_others(&[])).await;
    });
    drop(rt);
    if exit_code.get() == ExitCode::SUCCESS {
        restart.finish();
    }
    Ok(exit_code.get())
}

struct Cli {
    explicit_server: Option<String>,
    new_process: bool,
    target: Option<String>,
    settings_section: Option<settings_window::Section>,
    launch: launch_request::Request,
}

enum Parsed {
    Help,
    Version,
    Run(Cli),
}

fn parse_args(args: Vec<String>, explicit_server: Option<String>) -> Result<Parsed> {
    let mut cli = Cli {
        explicit_server,
        new_process: false,
        target: None,
        settings_section: None,
        launch: launch_request::Request::default(),
    };
    let (mut version, mut help, mut error) = (false, false, None);
    let mut args = args.into_iter().peekable();
    while let Some(a) = args.next() {
        let step = match a.as_str() {
            "-h" | "--help" => {
                help = true;
                Ok(())
            }
            "-V" | "--version" => {
                version = true;
                Ok(())
            }
            "--new-process" => {
                cli.new_process = true;
                Ok(())
            }
            "-S" | "--server" | "--socket" => match args.next() {
                Some(s) => {
                    cli.explicit_server = Some(s);
                    Ok(())
                }
                None => Err(anyhow::anyhow!("{a} needs a server address")),
            },
            "--settings" => {
                let section = match args.peek() {
                    Some(s) if !s.starts_with('-') => settings_section(&args.next().expect("peeked arg")),
                    _ => Ok(settings_window::Section::General),
                };
                section.map(|section| cli.settings_section = Some(section))
            }
            _ if a.starts_with("--settings=") => {
                settings_section(&a["--settings=".len()..]).map(|section| cli.settings_section = Some(section))
            }
            "--hold" => {
                cli.launch.hold = true;
                Ok(())
            }
            "-e" => {
                let command: Vec<String> = args.by_ref().collect();
                if command.is_empty() {
                    Err(anyhow::anyhow!("-e needs a command to run"))
                } else {
                    cli.launch.command = Some(command);
                    Ok(())
                }
            }
            "--dir" | "--title" | "--app-id" => match args.next() {
                Some(value) => set_launch_value(&mut cli.launch, &a, value),
                None => Err(anyhow::anyhow!("{a} needs a value")),
            },
            _ if a.starts_with("--dir=") || a.starts_with("--title=") || a.starts_with("--app-id=") => {
                let (option, value) = a.split_once('=').expect("matched =");
                set_launch_value(&mut cli.launch, option, value.to_owned())
            }
            _ if a.starts_with('-') => Err(anyhow::anyhow!("unknown option {a}")),
            _ if cli.target.is_none() => {
                cli.target = Some(a);
                Ok(())
            }
            _ => Err(anyhow::anyhow!("too many arguments")),
        };
        if let Err(e) = step {
            error.get_or_insert(e);
        }
    }
    // The version reads no settings, so it wins over help and over any
    // mistake elsewhere on the line.
    if version {
        return Ok(Parsed::Version);
    }
    if help {
        return Ok(Parsed::Help);
    }
    if let Some(e) = error {
        bail!("{e:#}\n\n{USAGE}");
    }
    if cli.launch.hold && cli.launch.command.is_none() {
        bail!("--hold needs -e and a command\n\n{USAGE}");
    }
    if cli.launch.is_requested() {
        let option = cli.launch.option();
        if cli.target.is_some() {
            bail!("{option} opens a new session, so it can't be used with a session name\n\n{USAGE}");
        }
        if cli.settings_section.is_some() {
            bail!("{option} can't be used with --settings\n\n{USAGE}");
        }
    }
    Ok(Parsed::Run(cli))
}

/// Only This Computer runs a command from this command line, and a
/// missing folder stops the launch before anything opens.
fn launch_shell(
    launch: launch_request::Request,
    explicit_server: &mut Option<String>,
    local_server: &str,
    working_dir: impl FnOnce() -> std::io::Result<std::path::PathBuf>,
) -> Result<Option<launch_request::Shell>> {
    if !launch.is_requested() {
        return Ok(None);
    }
    if let Some(named) = explicit_server.as_deref()
        && !workspace::allows_startup_argv(named, local_server)
    {
        bail!(
            "{} opens a new session on This Computer only, but -S, REX_SERVER or REX_SOCKET names another server",
            launch.option()
        );
    }
    // The window then opens on This Computer, not on the last session's host.
    *explicit_server = None;
    launch.shell(working_dir).map(Some)
}

fn settings_section(s: &str) -> Result<settings_window::Section> {
    settings_window::Section::parse(s).ok_or_else(|| anyhow::anyhow!("unknown settings section {s}"))
}

fn set_launch_value(launch: &mut launch_request::Request, option: &str, value: String) -> Result<()> {
    match option {
        "--dir" if value.is_empty() => bail!("--dir needs a folder"),
        "--dir" => launch.dir = Some(value),
        "--app-id" => {
            if value.len() > 255
                || !value.split('.').all(|part| {
                    part.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
                        && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                })
            {
                bail!("--app-id needs a valid application ID");
            }
            launch.app_id = Some(value);
        }
        _ => launch.title = Some(value),
    }
    Ok(())
}

fn launch_local_server<'a>(settings: &settings::Settings, env_socket: Option<&'a str>, default: &'a str) -> &'a str {
    // -S selects a connection, not which socket inherits This Computer's settings.
    env_socket
        .filter(|s| {
            server::is_local(s)
                && !settings
                    .remote_hosts
                    .iter()
                    .any(|h| server::is_local(&h.address) && server::same_server(&h.address, s))
        })
        .unwrap_or(default)
}

#[cfg(test)]
#[path = "../../test_support/property.rs"]
mod property;
#[cfg(test)]
mod test_bus;
#[cfg(test)]
mod test_socket;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_id_is_local_to_the_launch_and_stops_at_the_command() {
        for args in [&["--app-id=lab.Alpha_1-beta"][..], &["--app-id", "lab.Alpha_1-beta"]] {
            let launch = parsed(args).unwrap().launch;
            assert!(launch.is_requested());
            assert_eq!(launch.shell(|| unreachable!()).unwrap().app_id.as_deref(), Some("lab.Alpha_1-beta"));
        }
        for bad in ["", "a..b", "-a", "a/", ".a", "a.", "a b", "a\n", "λ", &"a".repeat(256)] {
            assert!(parsed(&[&format!("--app-id={bad}")]).is_err());
        }
        assert!(parsed(&["--app-id"]).is_err());
        assert!(parsed(&["--app-id=lab", "--settings"]).is_err());
        assert!(parsed(&["--app-id=lab", "session"]).is_err());
        let launch = parsed(&["-e", "demo", "--app-id=literal"]).unwrap().launch;
        assert!(launch.app_id.is_none());
        assert_eq!(launch.command.unwrap(), ["demo", "--app-id=literal"]);
    }

    #[test]
    fn hold_only_applies_before_a_command() {
        assert_eq!(refusal(&["--hold"]), "--hold needs -e and a command");
        assert!(parsed(&["--dir=.", "--hold"]).is_err());
        assert!(parsed(&["--hold", "-e"]).is_err());
        assert!(parsed(&["--settings", "--hold", "-e", "demo"]).is_err());
        let launch = parsed(&["--app-id=lab.Test", "--hold", "-e", "demo", "--hold", "a b"]).unwrap().launch;
        assert!(launch.hold);
        assert_eq!(launch.command.unwrap(), ["demo", "--hold", "a b"]);
        let launch = parsed(&["-e", "demo", "--hold"]).unwrap().launch;
        assert!(!launch.hold);
        assert_eq!(launch.command.unwrap(), ["demo", "--hold"]);
    }

    fn parsed(args: &[&str]) -> Result<Cli> {
        match parse_args(args.iter().map(|a| (*a).to_owned()).collect(), None)? {
            Parsed::Run(cli) => Ok(cli),
            Parsed::Help => panic!("asked for help"),
            Parsed::Version => panic!("asked for the version"),
        }
    }

    #[test]
    fn version_is_an_option_only_outside_option_values_and_the_command() {
        let version = |args: &[&str]| {
            matches!(parse_args(args.iter().map(|a| (*a).to_owned()).collect(), None), Ok(Parsed::Version))
        };
        for args in [&["--version"][..], &["-V"], &["work", "--version"], &["--title", "-e", "--version"]] {
            assert!(version(args), "{args:?}");
        }
        // It wins over help and over any mistake, in either order.
        for args in [
            &["--version", "--bogus"][..],
            &["--bogus", "--version"],
            &["--help", "--version"],
            &["--version", "--help"],
            &["--settings=nowhere", "-V"],
            &["a", "b", "--version"],
            &["--version", "-e"],
        ] {
            assert!(version(args), "{args:?}");
        }
        assert!(matches!(parse_args(vec!["--bogus".into(), "--help".into()], None), Ok(Parsed::Help)));
        for args in [&["-e", "htop", "--version"][..], &["--title", "--version"], &["-S", "--version"]] {
            assert!(!version(args), "{args:?}");
        }
        assert_eq!(parsed(&["-S", "-e", "-e", "htop"]).unwrap().explicit_server.as_deref(), Some("-e"));
    }

    fn refusal(args: &[&str]) -> String {
        let Err(error) = parsed(args) else { panic!("{args:?} was accepted") };
        error.to_string().lines().next().unwrap().to_owned()
    }

    #[test]
    fn everything_after_e_belongs_to_the_command() {
        let cli = parsed(&["--dir=/lab", "-e", "htop", "--", "-S", "/lab/other.sock", "--version", "-e"]).unwrap();
        assert_eq!(
            cli.launch.command.unwrap(),
            ["htop", "--", "-S", "/lab/other.sock", "--version", "-e"].map(str::to_owned)
        );
        assert_eq!(cli.launch.dir.as_deref(), Some("/lab"));
        assert_eq!(cli.explicit_server, None);
        assert_eq!(refusal(&["-e"]), "-e needs a command to run");
    }

    #[test]
    fn dir_and_title_take_a_joined_or_a_separate_value() {
        for args in
            [&["--dir=/lab/Lab Alpha", "--title=Lab Beta"][..], &["--dir", "/lab/Lab Alpha", "--title", "Lab Beta"]]
        {
            let cli = parsed(args).unwrap();
            assert_eq!(cli.launch.dir.as_deref(), Some("/lab/Lab Alpha"));
            assert_eq!(cli.launch.title.as_deref(), Some("Lab Beta"));
            assert_eq!(cli.launch.command, None);
        }
        assert_eq!(parsed(&["--title", "-e"]).unwrap().launch.title.as_deref(), Some("-e"));
        assert_eq!(refusal(&["--dir"]), "--dir needs a value");
        assert_eq!(refusal(&["--dir="]), "--dir needs a folder");
        assert_eq!(refusal(&["--title"]), "--title needs a value");
    }

    #[test]
    fn a_launch_refuses_a_session_name_or_settings() {
        assert_eq!(refusal(&["work", "-e", "htop"]), "-e opens a new session, so it can't be used with a session name");
        assert_eq!(
            refusal(&["--dir=/lab", "work"]),
            "--dir opens a new session, so it can't be used with a session name"
        );
        assert_eq!(refusal(&["--settings", "--title=Lab"]), "--title can't be used with --settings");
        assert!(!parsed(&["work"]).unwrap().launch.is_requested());
        let cli = parsed(&["-S", "/lab/server.sock", "-e", "htop"]).unwrap();
        assert_eq!(cli.explicit_server.as_deref(), Some("/lab/server.sock"));
    }

    #[test]
    fn a_launch_runs_on_this_computer_only() {
        let local = "/lab/server.sock";
        let title = || launch_request::Request { title: Some("Lab Alpha".into()), ..Default::default() };
        let no_folder = || -> std::io::Result<std::path::PathBuf> { panic!("no folder to resolve") };
        for named in [None, Some(local), Some("unix:///lab/server.sock")] {
            let mut server = named.map(str::to_owned);
            let shell = launch_shell(title(), &mut server, local, no_folder).unwrap().unwrap();
            assert_eq!(shell.label.as_deref(), Some("Lab Alpha"));
            assert_eq!(server, None);
        }
        for named in ["/lab/other.sock", "https://rex.example.invalid", "ssh://lab@example.invalid"] {
            let mut server = Some(named.to_owned());
            let command = launch_request::Request { command: Some(vec!["token-alpha".into()]), ..Default::default() };
            let error = launch_shell(command, &mut server, local, no_folder).unwrap_err().to_string();
            assert!(error.starts_with("-e opens a new session on This Computer only"), "{error}");
            assert!(!error.contains("token-alpha"));
        }
        let mut server = Some("/lab/other.sock".to_owned());
        assert_eq!(launch_shell(Default::default(), &mut server, local, no_folder).unwrap(), None);
        assert_eq!(server.as_deref(), Some("/lab/other.sock"));
    }

    #[test]
    fn this_computer_uses_the_default_or_an_unlisted_rex_socket() {
        let settings = settings::Settings::parse(
            r#"{"remote_hosts":[{"id":"saved","name":"Saved","address":"/lab/saved.sock"}]}"#,
        );
        let default = "/lab/server.sock";
        assert_eq!(launch_local_server(&settings, None, default), default);
        assert_eq!(launch_local_server(&settings, Some("unix:///lab/saved.sock"), default), default);
        assert_eq!(launch_local_server(&settings, Some("https://rex.example.test"), default), default);
        assert_eq!(launch_local_server(&settings, Some("/lab/alternate.sock"), default), "/lab/alternate.sock");
    }
}
