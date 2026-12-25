mod activity;
mod activity_picker;
mod app;
mod cli;
mod command_menu;
mod commands;
mod copy_mode;
mod draw;
mod frame;
mod host;
mod host_picker;
mod input;
mod keys;
mod layout;
mod links;
mod ports;
mod saved_hosts;
mod server_info;
mod status_line;
mod text_edit;
mod ui;

#[cfg(test)]
#[path = "../../test_support/property.rs"]
mod property;

#[test]
fn ci_trial() {
    let number = std::process::id();
    assert_eq!(number, number);
}

fn main() -> std::process::ExitCode {
    configure_terminal_colors();
    let mut runtime = tokio::runtime::Builder::new_multi_thread();
    // Leave explicit overrides, including invalid values, for Tokio to handle.
    if let Some(workers) =
        default_workers(std::env::var_os("TOKIO_WORKER_THREADS").is_some(), std::thread::available_parallelism().ok())
    {
        runtime.worker_threads(workers);
    }

    runtime.enable_all().build().expect("Failed building the Runtime").block_on(async {
        let args: Vec<String> = std::env::args().skip(1).collect();
        cli::run(&args).await
    })
}

fn configure_terminal_colors() {
    // Pane colors are terminal content, not optional command-line decoration.
    crossterm::style::force_color_output(true);
}

fn default_workers(override_present: bool, parallelism: Option<std::num::NonZeroUsize>) -> Option<usize> {
    (!override_present).then(|| parallelism.map_or(1, |cpus| cpus.get().min(2)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_the_default_and_leaves_explicit_overrides_to_tokio() {
        for (cpus, expected) in [(0, 1), (1, 1), (2, 2), (32, 2)] {
            let parallelism = std::num::NonZeroUsize::new(cpus);
            assert_eq!(default_workers(false, parallelism), Some(expected));
            assert_eq!(default_workers(true, parallelism), None);
        }
    }
}
