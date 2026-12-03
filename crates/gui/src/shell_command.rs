use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupCommandError {
    Nul,
    Multiline,
    Quoting,
    MissingExecutable,
}

impl fmt::Display for StartupCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Nul => "A startup command cannot contain a NUL character.",
            Self::Multiline => "Enter the startup command on one line.",
            Self::Quoting => "Check for an unmatched quote or unfinished escape.",
            Self::MissingExecutable => "Enter an executable before its arguments.",
        })
    }
}

impl std::error::Error for StartupCommandError {}

/// Parse an executable and arguments, not a shell program. Only the server
/// decides how to launch the resulting argv.
pub fn parse_startup_command(input: &str) -> Result<Option<Vec<String>>, StartupCommandError> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    if input.contains('\0') {
        return Err(StartupCommandError::Nul);
    }
    if input.contains(['\r', '\n']) {
        return Err(StartupCommandError::Multiline);
    }
    let argv = shlex::split(input).ok_or(StartupCommandError::Quoting)?;
    if argv.first().is_none_or(String::is_empty) {
        return Err(StartupCommandError::MissingExecutable);
    }
    Ok(Some(argv))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_command_preserves_argv_boundaries_and_literals() {
        let input = r#"  /bin/sh -c 'printf "[%s]\n" "$1"' sh "two words" ''  "#;
        assert_eq!(
            parse_startup_command(input).unwrap().unwrap(),
            ["/bin/sh", "-c", r#"printf "[%s]\n" "$1""#, "sh", "two words", ""]
        );
        assert_eq!(
            parse_startup_command("echo * $PATH ~ $(pwd) ; | > && one\\ two").unwrap().unwrap(),
            ["echo", "*", "$PATH", "~", "$(pwd)", ";", "|", ">", "&&", "one two"]
        );
    }

    #[test]
    fn startup_command_blank_clears_and_invalid_input_is_rejected() {
        for blank in ["", " \t\r\n ", "\u{2003}"] {
            assert_eq!(parse_startup_command(blank), Ok(None));
        }
        for (input, error) in [
            ("echo\0", StartupCommandError::Nul),
            ("echo a\nb", StartupCommandError::Multiline),
            ("echo 'a\rb'", StartupCommandError::Multiline),
            ("echo 'open", StartupCommandError::Quoting),
            ("echo \"open", StartupCommandError::Quoting),
            ("echo \\", StartupCommandError::Quoting),
            ("# comment only", StartupCommandError::MissingExecutable),
            ("'' argument", StartupCommandError::MissingExecutable),
        ] {
            assert_eq!(parse_startup_command(input), Err(error));
        }
    }
}
