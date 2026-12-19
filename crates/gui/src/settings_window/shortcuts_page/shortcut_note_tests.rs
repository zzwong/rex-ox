use super::Chord;
use crate::{actions::ClientActions, keybind::Keymap, server_keymap::ServerKeymap, workspace::Command};

fn shortcut_note(button: &str, server_chord: Option<Option<&Chord>>) -> Option<String> {
    super::shortcut_note(button, server_chord).map(|(hint, note)| format!("{hint} {note}"))
}

#[test]
fn notes_only_explain_differences_from_the_server_keymap() {
    let chord = Chord::parse("ctrl+shift+u").unwrap();
    let server_chord = Some(Some(&chord));
    assert_eq!(shortcut_note("Ctrl+Shift+U", server_chord), None);
    assert_eq!(
        shortcut_note("Ctrl+Shift+Z", server_chord),
        Some("Ctrl+Shift+U runs this, from the server's keymap".into())
    );
    assert_eq!(
        shortcut_note("Ctrl+Shift+Z", Some(None)),
        Some("Ctrl+Shift+Z does not run this in the server's keymap".into())
    );
    assert_eq!(shortcut_note("", Some(None)), None);
    assert_eq!(shortcut_note("", server_chord), Some("Ctrl+Shift+U runs this, from the server's keymap".into()));
    assert_eq!(shortcut_note("Ctrl+Shift+Z", None), None);
}

#[test]
fn a_shared_hint_does_not_make_logical_and_physical_chords_equal() {
    let map = ServerKeymap::parse(&serde_json::json!({"bindings": [
        {"keys": ["ctrl+[KeyJ]"], "action": "client.tab.next"}
    ]}));
    let keys = Keymap::from_server(&map, &ClientActions::new());
    let chord = keys.hint_chord(&Command::NextTab).unwrap();
    assert_eq!(chord.hint(), Chord::parse("Ctrl+J").unwrap().hint());
    let server_chord = Some(Some(chord));
    assert_eq!(shortcut_note("Ctrl+J", server_chord), Some("Ctrl+[KeyJ] runs this, from the server's keymap".into()));
    assert_eq!(shortcut_note("Ctrl+[KeyJ]", server_chord), None);
}
