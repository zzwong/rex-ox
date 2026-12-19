//! The `rex-tui list` command: prints the server's sessions.

use super::*;

/// Prints the server's sessions with how many windows each has.
pub async fn list(server: &str) -> Result<()> {
    let (ctl, _events) = Control::connect(server).await.context("connecting to the Rex server")?;
    // Both subscriptions make views available without joining any session.
    let sessions = match ctl.call("session.attach_all", json!({"event_scope": "session"})).await {
        Ok(_) => list_sessions(&ctl).await,
        Err(e) if control::is_method_unavailable(&e) => session::bootstrap(&ctl).await.map(|(sessions, _)| sessions),
        Err(e) => Err(e),
    }
    .map_err(|e| {
        if control::is_outcome_unknown(&e) {
            e
        } else if control::rpc_error_code(&e).is_some() {
            anyhow::anyhow!("Rex refused the session listing request")
        } else {
            anyhow::anyhow!("Could not list sessions. Check the host and try again.")
        }
    })?;
    if sessions.is_empty() {
        println!("no sessions");
    }
    let mut rows = Vec::with_capacity(sessions.len());
    for s in &sessions {
        let view = ctl.call("session.view", json!({"session_id": s.id})).await.unwrap_or_default();
        let view = if view.get("view").is_some() { &view["view"] } else { &view };
        let n = view["windows"].as_array().map_or(0, Vec::len);
        let windows = if n == 1 { "1 window".to_owned() } else { format!("{n} windows") };
        rows.push((listing_text(&s.label), windows, listing_text(&s.id)));
    }
    let label_column = rows.iter().map(|(label, ..)| label.width()).max().unwrap_or(0).min(LIST_LABEL_COLUMNS);
    for (label, windows, id) in rows {
        let pad = " ".repeat(label_column.saturating_sub(label.width()));
        println!("{label}{pad}  {windows:<10}  {id}");
    }
    ctl.close();
    Ok(())
}

/// The widest label column the plain listing pads to, so one outlying name
/// doesn't push every other row across the terminal.
const LIST_LABEL_COLUMNS: usize = 40;

/// A server string as one line of terminal text: anything a terminal would
/// carry out rather than show, such as a control character or a bidi override,
/// becomes a visible escape, so a label can't split the row or move the cursor.
fn listing_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\\' {
            out.push_str("\\\\");
        } else if display_text::safe_character(c) {
            out.push(c);
        } else {
            out.push_str(&format!("\\u{{{:x}}}", u32::from(c)));
        }
    }
    out
}
