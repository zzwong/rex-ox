//! Desktop theme import. Keep portal cancellation distinct from a failed request.

use std::path::PathBuf;

use ashpd::desktop::{ResponseError, file_chooser::SelectedFiles};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

/// The window the chooser is drawn over, which makes `modal` meaningful.
pub(super) type ParentWindow = (RawWindowHandle, RawDisplayHandle);

pub(super) async fn choose_file(parent: Option<ParentWindow>) -> anyhow::Result<Option<PathBuf>> {
    // Without a session bus, do not autolaunch one just to show this dialog.
    anyhow::ensure!(
        std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
            || std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|dir| PathBuf::from(dir).join("bus").exists()),
        "No desktop session bus"
    );
    let identifier = match &parent {
        Some((window, display)) => ashpd::WindowIdentifier::from_raw_handle(window, Some(display)).await,
        None => None,
    };
    // Ghostty themes often have no extension, so do not filter by suffix.
    let request = SelectedFiles::open_file()
        .identifier(identifier)
        .title("Import Theme File")
        .accept_label("Import")
        .modal(true)
        .send()
        .await?;
    match request.response() {
        Ok(files) => {
            let uri = files.uris().first().ok_or_else(|| anyhow::anyhow!("The chooser returned no file"))?;
            let path = url::Url::parse(uri.as_str())?
                .to_file_path()
                .map_err(|_| anyhow::anyhow!("The chooser did not return a local file"))?;
            Ok(Some(path))
        }
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        Err(err) => Err(err.into()),
    }
}
