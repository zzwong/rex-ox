//! Presentation for block kinds a client can display.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Terminal,
    Onboarding,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presentation {
    pub view: View,
    pub title: String,
    pub placeholder: Option<String>,
}

impl View {
    pub fn for_kind(kind: Option<&str>) -> Self {
        match kind {
            // Older views may omit the flavor for a terminal.
            None | Some("com.superlogical.terminal") => Self::Terminal,
            Some(k) if k.starts_with("com.superlogical.terminal.") => Self::Terminal,
            Some("com.superlogical.onboarding.onboarding") => Self::Onboarding,
            _ => Self::Unsupported,
        }
    }
}

pub fn presentation(kind: Option<&str>, title: Option<&str>) -> Presentation {
    let view = View::for_kind(kind);
    let kind = kind.unwrap_or_default();
    let title = title.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or_else(|| match view {
        View::Terminal => "Terminal".into(),
        View::Onboarding => "Welcome".into(),
        View::Unsupported => readable_kind(kind),
    });
    Presentation { view, title, placeholder: (view == View::Unsupported).then(|| unavailable(kind)) }
}

pub fn unavailable(kind: &str) -> String {
    format!("This client cannot display {kind} yet.")
}

fn readable_kind(kind: &str) -> String {
    let short = kind.strip_prefix("com.superlogical.").unwrap_or_else(|| kind.rsplit('.').next().unwrap_or(kind));
    short
        .split(['.', '-', '_'])
        .filter(|s| !s.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_and_title_choose_header_and_content() {
        let terminal = presentation(Some("com.superlogical.terminal.shell"), Some("Build"));
        assert_eq!(terminal, Presentation { view: View::Terminal, title: "Build".into(), placeholder: None });
        assert_eq!(presentation(None, None).title, "Terminal");
        assert_eq!(presentation(Some("com.superlogical.terminal.shell"), None).view, View::Terminal);
        let onboarding = presentation(Some("com.superlogical.onboarding.onboarding"), None);
        assert_eq!(onboarding, Presentation { view: View::Onboarding, title: "Welcome".into(), placeholder: None });
        for kind in
            ["com.superlogical.tunnel.dial", "org.example.future.widget", "com.superlogical.terminal-tools.widget"]
        {
            let unknown = presentation(Some(kind), Some("Preview"));
            assert_eq!(unknown.view, View::Unsupported);
            assert_eq!(unknown.title, "Preview");
            assert_eq!(
                unknown.placeholder.as_deref(),
                Some(format!("This client cannot display {kind} yet.").as_str())
            );
        }
        assert_eq!(presentation(Some("com.superlogical.tunnel.dial"), Some(" ")).title, "Tunnel Dial");
        assert_eq!(presentation(Some("org.example.future-widget"), None).title, "Future Widget");
    }
}
