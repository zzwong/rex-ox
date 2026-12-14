use std::sync::Arc;

use gpui_kit::{App, Context, Global, ImageFormat};
use gpui_linux::{
    PaneClipboardError as ReadError, PaneClipboardOffer, PaneClipboardPending, PaneClipboardReader, PaneClipboardSource,
};
use tokio::{
    runtime::Handle,
    sync::{Semaphore, oneshot},
};

use crate::workspace::SurfaceKey;

use super::{
    IMAGE_LIMIT, IMAGE_READ_ERROR, IMAGE_TOO_LARGE, PasteStarted, PasteTarget, UNSUPPORTED_FORMAT, Workspace,
    check_image, image_name,
};

const CLIPBOARD_CHANGED: &str = "The clipboard changed before Paste could read it. Copy the item and paste again.";
const TEXT_READ_ERROR: &str = "Couldn't read the clipboard text. Copy the text and paste again.";
const TEXT_TOO_LARGE: &str = "Clipboard text is too large to paste (16 MiB maximum). Copy less text and try again.";
const CAPTURE_BUSY: &str = "Too many pastes are waiting. Wait for them to finish, then paste again.";

// Limit both concurrent clipboard transfers and retained snapshots across windows.
const MAX_CAPTURES: usize = 4;
struct CaptureBudget(Arc<Semaphore>);
impl Global for CaptureBudget {}

impl Default for CaptureBudget {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(MAX_CAPTURES)))
    }
}

struct ClipboardReader(PaneClipboardReader);
impl Global for ClipboardReader {}

pub(crate) fn install_pane_clipboard(reader: PaneClipboardReader, cx: &mut App) {
    cx.set_global(ClipboardReader(reader));
}

pub(super) enum Selection {
    Empty,
    Pending(Pending),
    #[cfg(test)]
    Legacy,
    UnsupportedImage,
    Text(Source),
    Image(ImageFormat, Source),
    Error(ReadError),
    CapturedText(Result<String, ReadError>),
    CapturedImage(&'static str, Vec<u8>),
    Rejected(&'static str),
}

pub(super) enum Pending {
    Platform(PaneClipboardPending),
    #[cfg(test)]
    Fake(std::pin::Pin<Box<dyn std::future::Future<Output = Selection>>>),
}

pub(super) struct ClipboardText {
    pub(super) started: Option<PasteStarted>,
    pub(super) allowed: bool,
    pub(super) bracketed: bool,
}

pub(super) enum Source {
    Platform(PaneClipboardSource),
    #[cfg(test)]
    Fake(std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, ReadError>>>>),
}

pub(super) fn begin(cx: &App, allow_image: bool) -> Selection {
    if let Some(reader) = cx.try_global::<ClipboardReader>() {
        return reader.0.begin(IMAGE_LIMIT, allow_image).into();
    }
    #[cfg(test)]
    {
        let selection = cx.try_global::<FakeReader>().map_or(Selection::Legacy, |reader| (reader.0)());
        // The in-memory test clipboard has no platform transfer or negotiation.
        if !allow_image && matches!(selection, Selection::Legacy) {
            return cx.read_from_clipboard().and_then(|item| item.text()).map_or(Selection::Empty, captured_text);
        }
        selection
    }
    #[cfg(not(test))]
    {
        Selection::Empty
    }
}

impl From<PaneClipboardOffer> for Selection {
    fn from(offer: PaneClipboardOffer) -> Self {
        match offer {
            PaneClipboardOffer::Empty => Selection::Empty,
            PaneClipboardOffer::Pending(pending) => Selection::Pending(Pending::Platform(pending)),
            PaneClipboardOffer::UnsupportedImage => Selection::UnsupportedImage,
            PaneClipboardOffer::Text(source) => Selection::Text(Source::Platform(source)),
            PaneClipboardOffer::Image(format, source) => Selection::Image(format, Source::Platform(source)),
            PaneClipboardOffer::Error(error) => Selection::Error(error),
        }
    }
}

#[cfg(test)]
pub(super) struct FakeReader(pub(super) Box<dyn Fn() -> Selection>);
#[cfg(test)]
impl Global for FakeReader {}

pub(in crate::workspace) struct CapturedClipboard(oneshot::Sender<(PasteTarget, ClipboardText)>);

impl CapturedClipboard {
    pub(super) fn deliver_to(self, target: PasteTarget, text: ClipboardText) {
        let _ = self.0.send((target, text));
    }
}

pub(super) fn capture(
    rt: Handle,
    key: SurfaceKey,
    allow_image: bool,
    recovering: bool,
    cx: &mut Context<Workspace>,
) -> Result<CapturedClipboard, &'static str> {
    let permit = cx.default_global::<CaptureBudget>().0.clone().try_acquire_owned().map_err(|_| CAPTURE_BUSY)?;
    let selection = begin(cx, allow_image);
    #[cfg(test)]
    let selection = match selection {
        Selection::Legacy => match cx.read_from_clipboard().map(super::clipboard_paste) {
            Some(Ok(super::Paste::Text(text))) => captured_text(text),
            Some(Ok(super::Paste::Image(name, image))) => Selection::CapturedImage(name, image.bytes),
            Some(Err(message)) => Selection::Rejected(message),
            _ => Selection::Empty,
        },
        selection => selection,
    };
    let (send, destination) = oneshot::channel::<(PasteTarget, ClipboardText)>();
    let upload = (allow_image
        && matches!(selection, Selection::Pending(_) | Selection::Image(..) | Selection::CapturedImage(..)))
    .then(|| Workspace::hold_terminal_upload(cx));
    cx.spawn(async move |this, cx| {
        let _upload = upload;
        let selection = match selection {
            Selection::Pending(pending) => pending.resolve(rt.clone()).await,
            selection => selection,
        };
        // Drain text while this offer is still current, not after an earlier write settles.
        // Images normally wait for a live target and the upload slot before requesting bytes.
        let selection = match selection {
            Selection::Text(source) => match source.read(rt).await.and_then(decode_text) {
                Ok(text) => captured_text(text),
                Err(error) => Selection::CapturedText(Err(error)),
            },
            Selection::Image(format, source) if recovering => capture_image(format, source, rt).await,
            Selection::Error(ReadError::Changed) => Selection::Rejected(CLIPBOARD_CHANGED),
            selection => selection,
        };
        if let Ok((target, text)) = destination.await {
            let _ = key.update(&this, cx, |ws, cx| {
                if target.is_current(ws) {
                    ws.paste_from_pane_clipboard(target, selection, text, cx);
                }
            });
        }
        drop(permit);
    })
    .detach();
    Ok(CapturedClipboard(send))
}

fn captured_text(text: String) -> Selection {
    Selection::CapturedText(if text.len() <= IMAGE_LIMIT { Ok(text) } else { Err(ReadError::TooLarge) })
}

fn decode_text(bytes: Vec<u8>) -> Result<String, ReadError> {
    String::from_utf8(bytes).map_err(|_| ReadError::Read)
}

async fn capture_image(format: ImageFormat, source: Source, rt: Handle) -> Selection {
    let result = async {
        let name = image_name(format).ok_or(UNSUPPORTED_FORMAT)?;
        let bytes = source.read(rt).await.map_err(|error| match error {
            ReadError::TooLarge => IMAGE_TOO_LARGE,
            ReadError::Changed => CLIPBOARD_CHANGED,
            ReadError::Read => IMAGE_READ_ERROR,
        })?;
        check_image(format, &bytes)?;
        Ok(Selection::CapturedImage(name, bytes))
    };
    result.await.unwrap_or_else(Selection::Rejected)
}

impl Pending {
    async fn resolve(self, rt: Handle) -> Selection {
        match self {
            Self::Platform(pending) => {
                let (probe, resolve) = pending.split();
                match rt.spawn_blocking(probe).await.unwrap_or(Err(ReadError::Read)) {
                    Ok(candidate) => resolve(candidate).into(),
                    Err(error) => Selection::Error(error),
                }
            }
            #[cfg(test)]
            Self::Fake(work) => work.await,
        }
    }
}

impl Source {
    async fn read(self, rt: Handle) -> Result<Vec<u8>, ReadError> {
        match self {
            Self::Platform(source) => {
                let (work, selection) = source.start()?;
                // A stalled owner must not occupy a GPUI worker or a Rex network thread.
                let result = rt.spawn_blocking(move || work.read()).await.unwrap_or(Err(ReadError::Read));
                selection.validate()?;
                result
            }
            #[cfg(test)]
            Self::Fake(read) => read.await,
        }
    }
}

impl Workspace {
    pub(super) fn paste_from_pane_clipboard(
        &mut self,
        target: PasteTarget,
        selection: Selection,
        text: ClipboardText,
        cx: &mut Context<Self>,
    ) {
        let result = match selection {
            Selection::Empty | Selection::Error(ReadError::Changed) => Ok(()),
            Selection::Pending(pending) => {
                self.resolve_clipboard(target, pending, text, cx);
                Ok(())
            }
            #[cfg(test)]
            Selection::Legacy => return self.paste_from_legacy_clipboard(target, text.started, text.allowed, cx),
            Selection::UnsupportedImage => Err(UNSUPPORTED_FORMAT),
            Selection::Error(_) => Err("Couldn't read the clipboard. Copy the item and paste again."),
            Selection::Rejected(message) => Err(message),
            Selection::Image(format, source) => self.read_clipboard_image(target, format, source, cx),
            Selection::CapturedImage(name, bytes) => self.start_image_paste(target, name, bytes, None, cx),
            Selection::CapturedText(result) => match result {
                Ok(value) if value.is_empty() => Ok(()),
                _ if !text.allowed => {
                    self.connection_receipt
                        .input
                        .note_failure(target.connection, rex_core::input::InputFailure::WaitingDiscarded);
                    Ok(())
                }
                Ok(value) => {
                    if let Some(reservation) = self.reserve_pane_paste(&target, text.started, text.bracketed) {
                        self.finish_pane_paste(target, reservation, value, cx);
                    }
                    Ok(())
                }
                Err(ReadError::Changed) => Err(CLIPBOARD_CHANGED),
                Err(ReadError::TooLarge) => Err(TEXT_TOO_LARGE),
                Err(ReadError::Read) => Err(TEXT_READ_ERROR),
            },
            Selection::Text(source) => {
                if text.allowed {
                    self.read_clipboard_text(target, source, text, cx);
                } else {
                    self.connection_receipt
                        .input
                        .note_failure(target.connection, rex_core::input::InputFailure::WaitingDiscarded);
                }
                Ok(())
            }
        };
        self.show_clipboard_error(result, cx);
    }

    fn resolve_clipboard(
        &mut self,
        target: PasteTarget,
        pending: Pending,
        text: ClipboardText,
        cx: &mut Context<Self>,
    ) {
        let rt = self.rt.clone();
        let key = self.surface.key;
        let upload = Self::hold_terminal_upload(cx);
        cx.spawn(async move |this, cx| {
            let _upload = upload;
            let selection = pending.resolve(rt).await;
            let _ = key.update(&this, cx, |ws, cx| {
                if !target.is_current(ws) {
                    return;
                }
                // Keep keys behind negotiation. Only text keeps that position during transfer.
                ws.paste_from_pane_clipboard(target, selection, text, cx);
            });
        })
        .detach();
    }

    fn read_clipboard_image(
        &mut self,
        target: PasteTarget,
        format: ImageFormat,
        source: Source,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let name = image_name(format).ok_or(UNSUPPORTED_FORMAT)?;
        let claim = self.image_paste.start()?;
        let upload = Self::hold_terminal_upload(cx);
        let rt = self.rt.clone();
        let key = self.surface.key;
        cx.spawn(async move |this, cx| {
            let _upload = upload;
            let result = source.read(rt).await;
            let _ = key.update(&this, cx, |ws, cx| {
                if !target.is_current(ws) {
                    return;
                }
                let outcome = match result {
                    Err(ReadError::Changed) => return,
                    Err(ReadError::TooLarge) => Err(IMAGE_TOO_LARGE),
                    Err(_) => Err(IMAGE_READ_ERROR),
                    Ok(bytes) => check_image(format, &bytes)
                        .and_then(|()| ws.start_image_paste(target, name, bytes, Some(claim), cx)),
                };
                ws.show_clipboard_error(outcome, cx);
            });
        })
        .detach();
        Ok(())
    }

    fn read_clipboard_text(
        &mut self,
        target: PasteTarget,
        source: Source,
        text: ClipboardText,
        cx: &mut Context<Self>,
    ) {
        let Some(reservation) = self.reserve_pane_paste(&target, text.started, text.bracketed) else { return };
        #[cfg(feature = "terminal-bench")]
        if self.is_layer_stage() {
            crate::terminal_bench::handoff_input("pane-window-clipboard-pending", "paste");
        }
        let rt = self.rt.clone();
        let key = self.surface.key;
        cx.spawn(async move |this, cx| {
            let result = source.read(rt).await.and_then(decode_text);
            let _ = key.update(&this, cx, |ws, cx| {
                if !target.is_current(ws) {
                    return;
                }
                match result {
                    Ok(text) if !text.is_empty() => ws.finish_pane_paste(target, reservation, text, cx),
                    Ok(_) | Err(ReadError::Changed) => {}
                    Err(ReadError::TooLarge) => ws.show_clipboard_error(Err(TEXT_TOO_LARGE), cx),
                    Err(ReadError::Read) => ws.show_clipboard_error(Err(TEXT_READ_ERROR), cx),
                }
            });
        })
        .detach();
    }
}
