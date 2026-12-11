use std::{
    io::{self, Write},
    process::ExitCode,
};

use anyhow::{Result, anyhow, bail};
use rex_core::{control::Control, probe, server, session};
use serde_json::json;

use crate::app::{self, Launch};

const USAGE: &str = "\
usage: rex-tui [-S SERVER] [SESSION]       attach by label, ID, or ID suffix
       rex-tui [-S SERVER] attach SESSION  attach to one existing session
       rex-tui [-S SERVER] create NAME     create a new shell session and attach
       rex-tui [-S SERVER] ls [--json]     list sessions
       rex-tui [-S SERVER] probe          test a Rex terminal using a temporary session
       rex-tui -h, --help                 show this help
       rex-tui -V, --version              print versions and the build commit

With no SESSION, attaches to the first session, creating one named main if
there are none. 'attach' checks for a full ID, then an exact label, then an
ID suffix, and rejects ties. Use 'attach ls' or '-- ls' for a session named
ls. Use '--' before a name starting with a dash.
The default shortcut for command help is ctrl+] then ?.
Set local shortcuts in $XDG_CONFIG_HOME/rex-tui/keys.json. When XDG_CONFIG_HOME
is unset or relative, use $HOME/.config/rex-tui/keys.json instead.

probe creates a temporary rex-tui-probe session on the selected server, writes
test output, and attempts to clean it up.
-S, --server, and --socket select the server.
SERVER is a socket path, unix://PATH, or a host such as rex.your-tailnet.ts.net,
reached over HTTPS (http://HOST:PORT for plain HTTP), or
ssh://[USER@]HOST[:PORT][/SOCKET], reached through ssh. It defaults to
$REX_SERVER, then $REX_SOCKET, then This Computer's socket:
$REX_RUNTIME_DIR/server.sock when absolute, else /run/user/$UID/rex/server.sock.";

enum Command<'a> {
    Launch(Launch<'a>),
    List,
    ListJson,
    Probe,
    Help,
    Version,
}

fn parse(args: &[String]) -> Result<(Command<'_>, Option<&str>)> {
    let options = args.split(|arg| arg == "--").next().unwrap_or_default();
    if rex_core::version::requested(options) {
        return Ok((Command::Version, None));
    }
    let mut endpoint = None;
    let mut positional = Vec::new();
    let mut literal = false;
    let mut json = false;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            _ if literal => positional.push((arg, true)),
            "--" => literal = true,
            "-h" | "--help" => return Ok((Command::Help, None)),
            "-S" | "--server" | "--socket" => {
                endpoint =
                    Some(args.next().filter(|s| *s != "--").ok_or_else(|| anyhow!("{arg} needs a server address"))?);
            }
            "--json" => json = true,
            _ if arg.starts_with('-') => bail!("unknown option {arg}"),
            _ => positional.push((arg, false)),
        }
    }
    let command = match positional.as_slice() {
        [("ls", false)] if json => Command::ListJson,
        _ if json => bail!("--json requires ls"),
        [("ls", false)] => Command::List,
        [("probe", false)] => Command::Probe,
        [("attach", false), (target, _)] if !target.trim().is_empty() => Command::Launch(Launch::Attach(target)),
        [("create", false), (name, _)] if !name.trim().is_empty() => Command::Launch(Launch::Create(name)),
        [("attach", false)] | [("attach", false), _] => bail!("attach needs a session target"),
        [("create", false)] | [("create", false), _] => bail!("create needs a session name"),
        [(target, _)] => Command::Launch(Launch::Default(Some(target))),
        [] => Command::Launch(Launch::Default(None)),
        _ => bail!("too many arguments"),
    };
    Ok((command, endpoint))
}

pub async fn run(args: &[String]) -> ExitCode {
    let (command, endpoint) = match parse(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("{error}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let endpoint = endpoint.map_or_else(server::default_server, str::to_owned);
    if !matches!(command, Command::Help | Command::Version)
        && let Some(refusal) = server::address_refusal(&endpoint)
    {
        eprintln!("Error: {refusal}");
        return ExitCode::FAILURE;
    }
    let json_output = matches!(command, Command::ListJson);
    let outcome = match command {
        Command::Launch(launch) => app::run(endpoint, launch).await.map_err(launch_error),
        Command::List => app::list(&endpoint).await,
        Command::ListJson => list_json(&endpoint).await,
        Command::Probe => probe::run(&endpoint).await.map_err(launch_error),
        Command::Help => {
            println!("{USAGE}");
            Ok(())
        }
        Command::Version => {
            println!("{}", rex_core::version::report("rex-tui", &rex_core::build_version!()));
            Ok(())
        }
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if let Some(message) = server::bare_host_failure(&error) {
                eprintln!("{message}");
            } else if json_output {
                eprintln!("Error: {error}");
            } else {
                eprintln!("Error: {error:?}");
            }
            ExitCode::FAILURE
        }
    }
}

async fn list_json(endpoint: &str) -> Result<()> {
    let (ctl, _events) = Control::connect_as(endpoint, "rex-tui").await.map_err(|err| {
        if server::bare_host_failure(&err).is_some() { err } else { anyhow!("Could not connect to Rex") }
    })?;
    let sessions = session::checked_list_sessions_on_connection(&ctl, ctl.connection())
        .await
        .map_err(|_| anyhow!("Could not list sessions"))?;
    ctl.close();
    let rows: Vec<_> = sessions.into_iter().map(|s| json!({"id": s.id, "label": s.label})).collect();
    let output = serde_json::to_string(&rows)?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{output}")?;
    stdout.flush()?;
    Ok(())
}

fn launch_error(error: anyhow::Error) -> anyhow::Error {
    if session::create::unconfirmed_create_method(&error) == Some("session.create") {
        anyhow!("Session not confirmed. Check the session list before trying again.")
    } else {
        error
    }
}
