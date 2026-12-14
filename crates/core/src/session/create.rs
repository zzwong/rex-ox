//! One intentional creation on one negotiated control connection.

use std::{fmt, future::Future};

use anyhow::Result;
use serde_json::{Value, json};

use super::{block_cwd_on_connection, shell_layout_with_command};
use crate::control::{self, Control};

pub struct InitialWindow {
    pub window_label: Option<String>,
    pub layout: Value,
}

#[derive(Default)]
pub struct CreateSession {
    pub label: Option<String>,
    pub initial_windows: Option<Vec<InitialWindow>>,
}

impl CreateSession {
    pub fn shell(label: Option<&str>, argv: Option<&[String]>) -> Self {
        Self::shell_in(label, argv, None)
    }

    pub fn shell_in(label: Option<&str>, argv: Option<&[String]>, cwd: Option<&str>) -> Self {
        Self::single_window(label, shell_layout_with_command(cwd, argv))
    }

    /// Ask Rex to keep the pane even if the program exits before the first attach.
    pub fn held_command(label: Option<&str>, argv: &[String], cwd: Option<&str>) -> Self {
        let mut layout = shell_layout_with_command(cwd, Some(argv));
        layout["block"]["options"]["exit"] = json!({"on_completion": false});
        Self::single_window(label, layout)
    }

    fn single_window(label: Option<&str>, layout: Value) -> Self {
        Self {
            label: label.map(str::to_owned),
            initial_windows: Some(vec![InitialWindow { window_label: None, layout }]),
        }
    }
}

pub struct NewWindow {
    pub session_id: String,
    pub layout: Value,
    pub window_label: Option<String>,
    pub focus: Option<bool>,
}

impl NewWindow {
    pub fn new(session_id: &str, layout: Value) -> Self {
        Self { session_id: session_id.to_owned(), layout, window_label: None, focus: None }
    }
}

#[derive(Clone, Copy)]
pub enum Direction {
    Horizontal,
    Vertical,
}

impl Direction {
    fn wire(self) -> &'static str {
        match self {
            Self::Horizontal => "horizontal",
            Self::Vertical => "vertical",
        }
    }
}

#[derive(Clone, Copy)]
pub enum Side {
    Before,
    After,
}

impl Side {
    fn wire(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
        }
    }
}

pub struct NewSplit {
    pub session_id: String,
    pub layout: Value,
    pub direction: Direction,
    pub side: Side,
    pub window_id: Option<String>,
    pub anchor_id: Option<String>,
    pub ratio: Option<f64>,
    pub focus: Option<bool>,
}

impl NewSplit {
    pub fn new(session_id: &str, layout: Value, direction: Direction, side: Side) -> Self {
        Self {
            session_id: session_id.to_owned(),
            layout,
            direction,
            side,
            window_id: None,
            anchor_id: None,
            ratio: None,
            focus: None,
        }
    }
}

pub struct NewLayer {
    pub session_id: String,
    pub layout: Value,
    pub bounds: [f64; 4],
    pub window_id: Option<String>,
    pub focus: Option<bool>,
}

pub struct NewBlock {
    pub session_id: String,
    pub flavor: String,
    pub options: Option<Value>,
    pub label: Option<String>,
}

fn optional(body: &mut Value, field: &str, value: Option<impl Into<Value>>) {
    if let Some(value) = value {
        body[field] = value.into();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct CreatedSession {
    pub session_id: String,
    pub initial_windows: Option<Vec<CreatedWindow>>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CreatedWindow {
    pub window_id: String,
    pub block_ids: Vec<String>,
    pub revision: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CreatedSplit {
    pub anchor_id: String,
    pub block_ids: Vec<String>,
    pub split_ids: Vec<String>,
    pub revision: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CreatedLayer {
    pub layer_id: String,
    pub block_ids: Vec<String>,
    pub revision: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CreatedBlock {
    pub block_id: String,
    pub revision: Option<u64>,
}

fn id(value: &Value) -> Option<String> {
    value.as_str().filter(|s| !s.trim().is_empty()).map(str::to_owned)
}

fn ids(value: &Value) -> Option<Vec<String>> {
    let values = value.as_array()?;
    if values.is_empty() {
        return None;
    }
    values.iter().map(id).collect()
}

mod private {
    pub trait Sealed {}
}

pub trait Create: Send + private::Sealed {
    const METHOD: &'static str;
    type Reply;

    #[doc(hidden)]
    fn body(self) -> Value;
    #[doc(hidden)]
    fn decode(payload: &Value) -> Option<Self::Reply>;
}

impl private::Sealed for CreateSession {}
impl Create for CreateSession {
    const METHOD: &'static str = "session.create";
    type Reply = CreatedSession;

    fn body(self) -> Value {
        let mut body = json!({});
        optional(&mut body, "label", self.label);
        optional(
            &mut body,
            "initial_windows",
            self.initial_windows.map(|windows| {
                windows
                    .into_iter()
                    .map(|window| {
                        let mut body = json!({"layout": window.layout});
                        optional(&mut body, "window_label", window.window_label);
                        body
                    })
                    .collect::<Vec<_>>()
            }),
        );
        body
    }

    fn decode(payload: &Value) -> Option<CreatedSession> {
        let initial_windows = match &payload["initial_windows"] {
            Value::Null => None,
            windows => Some(windows.as_array()?.iter().map(NewWindow::decode).collect::<Option<Vec<_>>>()?),
        };
        Some(CreatedSession { session_id: id(&payload["session_id"])?, initial_windows })
    }
}

impl private::Sealed for NewWindow {}
impl Create for NewWindow {
    const METHOD: &'static str = "session.new_window";
    type Reply = CreatedWindow;

    fn body(self) -> Value {
        let mut body = json!({"session_id": self.session_id, "layout": self.layout});
        optional(&mut body, "window_label", self.window_label);
        optional(&mut body, "focus", self.focus);
        body
    }

    fn decode(payload: &Value) -> Option<CreatedWindow> {
        let block_ids = match payload.get("block_ids") {
            None => Vec::new(),
            Some(blocks) => blocks.as_array()?.iter().map(id).collect::<Option<Vec<_>>>()?,
        };
        Some(CreatedWindow { window_id: id(&payload["window_id"])?, block_ids, revision: payload["revision"].as_u64() })
    }
}

impl private::Sealed for NewSplit {}
impl Create for NewSplit {
    const METHOD: &'static str = "session.new_split";
    type Reply = CreatedSplit;

    fn body(self) -> Value {
        let mut body = json!({"session_id": self.session_id, "layout": self.layout,
            "direction": self.direction.wire(), "side": self.side.wire()});
        optional(&mut body, "window_id", self.window_id);
        optional(&mut body, "anchor_id", self.anchor_id);
        optional(&mut body, "ratio", self.ratio);
        optional(&mut body, "focus", self.focus);
        body
    }

    fn decode(payload: &Value) -> Option<CreatedSplit> {
        Some(CreatedSplit {
            anchor_id: id(&payload["anchor_id"])?,
            block_ids: ids(&payload["block_ids"])?,
            split_ids: ids(&payload["split_ids"])?,
            revision: payload["revision"].as_u64(),
        })
    }
}

impl private::Sealed for NewLayer {}
impl Create for NewLayer {
    const METHOD: &'static str = "session.new_layer";
    type Reply = CreatedLayer;

    fn body(self) -> Value {
        let mut body = json!({"session_id": self.session_id, "layout": self.layout, "bounds": self.bounds});
        optional(&mut body, "window_id", self.window_id);
        optional(&mut body, "focus", self.focus);
        body
    }

    fn decode(payload: &Value) -> Option<CreatedLayer> {
        Some(CreatedLayer {
            layer_id: id(&payload["layer_id"])?,
            block_ids: ids(&payload["block_ids"])?,
            revision: payload["revision"].as_u64(),
        })
    }
}

impl private::Sealed for NewBlock {}
impl Create for NewBlock {
    const METHOD: &'static str = "session.new_block";
    type Reply = CreatedBlock;

    fn body(self) -> Value {
        let mut body = json!({"session_id": self.session_id, "flavor": self.flavor});
        optional(&mut body, "options", self.options);
        optional(&mut body, "label", self.label);
        body
    }

    fn decode(payload: &Value) -> Option<CreatedBlock> {
        Some(CreatedBlock { block_id: id(&payload["block_id"])?, revision: payload["revision"].as_u64() })
    }
}

pub trait ShellCreate: Create {
    fn session_id(&self) -> &str;
    fn layout_mut(&mut self) -> &mut Value;
}

macro_rules! shell_create {
    ($input:ty) => {
        impl ShellCreate for $input {
            fn session_id(&self) -> &str {
                &self.session_id
            }
            fn layout_mut(&mut self) -> &mut Value {
                &mut self.layout
            }
        }
    };
}

shell_create!(NewWindow);
shell_create!(NewSplit);
shell_create!(NewLayer);

/// A success envelope did not identify what was made. The mutation may have taken effect.
#[derive(Debug)]
pub struct MalformedCreateReply(&'static str);

impl MalformedCreateReply {
    pub fn for_operation<T: Create>() -> Self {
        Self(T::METHOD)
    }
}

impl fmt::Display for MalformedCreateReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: Rex did not identify what it created (outcome unknown)", self.0)
    }
}

impl std::error::Error for MalformedCreateReply {}

pub fn is_create_unconfirmed(err: &anyhow::Error) -> bool {
    creation_unconfirmed(err) || err.is::<MalformedCreateReply>()
}

fn creation_unconfirmed(err: &anyhow::Error) -> bool {
    control::is_outcome_unknown(err) || control::rpc_error_kind(err) == Some(control::RpcKind::TimedOut)
}

#[derive(Debug)]
struct CreateReplyUnconfirmed(&'static str);

impl fmt::Display for CreateReplyUnconfirmed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: Rex did not confirm creation", self.0)
    }
}

/// Identifies a failed creation step without conflating it with an unanswered
/// read or follow-up mutation in a multi-step operation.
pub fn unconfirmed_create_method(err: &anyhow::Error) -> Option<&'static str> {
    err.downcast_ref::<CreateReplyUnconfirmed>()
        .map(|step| step.0)
        .or_else(|| err.downcast_ref::<MalformedCreateReply>().map(|reply| reply.0))
}

/// A single use, even if the input needs to wait for a read or an ordered job.
/// Neither the action nor the key is carried to a replacement connection.
pub struct CreateAction {
    ctl: Control,
    connection: u64,
    key: Option<String>,
}

impl CreateAction {
    pub(crate) fn new(ctl: Control, connection: u64, key: Option<String>) -> Self {
        Self { ctl, connection, key }
    }

    pub fn with<T: Create>(self, input: T) -> Creation<T> {
        Creation { action: self, input }
    }
}

pub struct Creation<T> {
    action: CreateAction,
    input: T,
}

impl<T: Create> Creation<T> {
    fn request_payload(self) -> impl Future<Output = Result<Value>> + Send + use<T> {
        let CreateAction { ctl, connection, key } = self.action;
        let reply = ctl.request_creation(connection, T::METHOD, self.input.body(), key);
        async move {
            reply.await.map_err(
                |e| {
                    if creation_unconfirmed(&e) { e.context(CreateReplyUnconfirmed(T::METHOD)) } else { e }
                },
            )
        }
    }

    fn request(self) -> impl Future<Output = Result<T::Reply>> + Send + use<T> {
        let reply = self.request_payload();
        async move {
            let payload = reply.await?;
            T::decode(&payload).ok_or_else(|| MalformedCreateReply::for_operation::<T>().into())
        }
    }

    pub async fn send(self) -> Result<T::Reply> {
        self.request().await
    }

    /// For callers that use events or a view rather than IDs from the reply.
    pub async fn acknowledge(self) -> Result<()> {
        self.request_payload().await.map(|_| ())
    }
}

impl Creation<CreateSession> {
    pub async fn session_id(self) -> Result<String> {
        let payload = self.request_payload().await?;
        id(&payload["session_id"]).ok_or_else(|| MalformedCreateReply::for_operation::<CreateSession>().into())
    }

    pub(crate) async fn session_and_first_block(self) -> Result<(String, String)> {
        let payload = self.request_payload().await?;
        id(&payload["session_id"])
            .zip(id(&payload["initial_windows"][0]["block_ids"][0]))
            .ok_or_else(|| MalformedCreateReply::for_operation::<CreateSession>().into())
    }
}

impl Creation<NewWindow> {
    pub(super) async fn window_id(self) -> Result<String> {
        let payload = self.request_payload().await?;
        id(&payload["window_id"]).ok_or_else(|| MalformedCreateReply::for_operation::<NewWindow>().into())
    }

    /// This caller can show the destination's own active tab when Rex
    /// acknowledges the request without supplying a window ID.
    pub(super) async fn shell_with_optional_window(
        self,
        source: Option<&str>,
        argv: Option<&[String]>,
    ) -> Result<Option<String>> {
        let payload = self.prepare_shell(source, argv).await.request_payload().await?;
        Ok(id(&payload["window_id"]))
    }

    pub(super) async fn first_block(self) -> Result<String> {
        let payload = self.request_payload().await?;
        id(&payload["block_ids"][0]).ok_or_else(|| MalformedCreateReply::for_operation::<NewWindow>().into())
    }
}

impl<T: ShellCreate> Creation<T> {
    /// Queues the create now. A cross-tab move needs the holder, but the
    /// window ID is only a hint for presenting and focusing the new tab.
    pub fn request_placeholder(self) -> impl Future<Output = Result<(Vec<String>, Option<String>)>> + Send + use<T> {
        let reply = self.request_payload();
        async move {
            let payload = reply.await?;
            let blocks = ids(&payload["block_ids"]).ok_or_else(MalformedCreateReply::for_operation::<T>)?;
            Ok((blocks, id(&payload["window_id"])))
        }
    }
}

impl Creation<NewBlock> {
    /// Queues the create now. An unidentified detached block must not be closed or used by guessing an ID.
    pub(crate) fn open_detached(self) -> impl Future<Output = Result<CreatedBlock>> + Send {
        let (ctl, connection, session) =
            (self.action.ctl.clone(), self.action.connection, self.input.session_id.clone());
        let reply = self.request();
        async move {
            let result = reply.await;
            if result.as_ref().is_err_and(is_create_unconfirmed) {
                // Inventory is authoritative, but cannot attribute any block to this request.
                // Neither a transfer nor a tunnel may continue without the acknowledged ID.
                let payload = json!({"session_id": session});
                if ctl.same_client_on_connection(connection, connection) {
                    let inventory = ctl.request_on_connection(connection, "session.list_blocks", payload);
                    tokio::spawn(async move {
                        let _ = inventory.await;
                    });
                } else {
                    tokio::spawn(async move {
                        // Use the same recovery window as a local control link,
                        // not the short deadline for an optional preflight read.
                        let _ = tokio::time::timeout(control::LOCAL_GIVE_UP, async {
                            if let Some(current) = ctl.wait_for_same_client(connection).await {
                                let _ = ctl.call_on_connection(current, "session.list_blocks", payload).await;
                            }
                        })
                        .await;
                    });
                }
                return result.map_err(|e| e.context("Detached block creation was not confirmed (outcome unknown)"));
            }
            result
        }
    }
}

pub struct ShellCreated {
    pub revision: Option<u64>,
    pub window_id: Option<String>,
}

impl<T: ShellCreate> Creation<T> {
    pub(super) fn with_layout(mut self, layout: Value) -> Self {
        *self.input.layout_mut() = layout;
        self
    }

    /// The optional cwd read must use the same connection as the creation.
    pub async fn shell_beside(self, source: Option<&str>, argv: Option<&[String]>) -> Result<T::Reply> {
        self.prepare_shell(source, argv).await.send().await
    }

    /// Acknowledgement alone settles creation; a revision, when present,
    /// also lets the caller wait for the new focus before routing input.
    pub async fn shell_revision(self, source: Option<&str>, argv: Option<&[String]>) -> Result<Option<u64>> {
        Ok(self.shell_created(source, argv).await?.revision)
    }

    pub async fn shell_created(self, source: Option<&str>, argv: Option<&[String]>) -> Result<ShellCreated> {
        self.prepare_shell(source, argv).await.request_shell_created().await
    }

    /// Submit the prepared shell creation now, returning a future for its reply.
    pub fn request_shell_created(self) -> impl Future<Output = Result<ShellCreated>> + Send + use<T> {
        let answer = self.request_payload();
        async move {
            let reply = answer.await?;
            Ok(ShellCreated { revision: reply["revision"].as_u64(), window_id: id(&reply["window_id"]) })
        }
    }

    /// Read the optional cwd and fill in the shell layout without submitting the creation.
    pub async fn prepare_shell(self, source: Option<&str>, argv: Option<&[String]>) -> Self {
        let cwd = match source {
            Some(block) => {
                block_cwd_on_connection(&self.action.ctl, self.action.connection, self.input.session_id(), block).await
            }
            None => None,
        };
        self.with_layout(shell_layout_with_command(cwd.as_deref(), argv))
    }
}
