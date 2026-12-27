pub(crate) fn bare(args: &[String], env: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    args.is_empty()
        && ["REX_SERVER", "REX_SOCKET", rex_core::ssh::ASKPASS_SOCKET_ENV].into_iter().all(|key| env(key).is_none())
}

pub(crate) fn repeatable(args: &[String], env: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    env("WAYLAND_SOCKET").is_none() && bare(args, env)
}

pub(crate) fn background(bare: bool, elected: bool, show_window: bool, migration_notice: bool) -> bool {
    // Only an elected desktop launch can promise that the next launch will reach it.
    bare && elected && !show_window && !migration_notice
}

const ACTIVATION_TOKEN_ENV: &str = "XDG_ACTIVATION_TOKEN";

/// Takes the launcher's token without letting child processes inherit it.
///
/// # Safety
/// Must run before any other thread can read or mutate the environment.
pub(crate) unsafe fn take_activation_token() -> Option<String> {
    let token = std::env::var_os(ACTIVATION_TOKEN_ENV)?;
    unsafe { std::env::remove_var(ACTIVATION_TOKEN_ENV) };
    token.into_string().ok().filter(|token| !token.is_empty())
}
