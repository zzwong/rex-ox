use std::fmt;

use tokio_tungstenite::tungstenite::protocol::CloseFrame;

/// The server's device policy revoked access to the connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevicePolicyStop;

impl DevicePolicyStop {
    pub const MESSAGE: &str = "closed by server device policy";

    pub(super) fn matches(frame: Option<&CloseFrame>) -> bool {
        frame.is_some_and(|f| {
            u16::from(f.code) == 1008 && f.reason == "the device policy no longer allows this connection"
        })
    }
}

impl fmt::Display for DevicePolicyStop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(Self::MESSAGE)
    }
}

impl std::error::Error for DevicePolicyStop {}

/// Why an established control connection will not reconnect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Disconnect {
    Message(String),
    DevicePolicy,
}

impl From<String> for Disconnect {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for Disconnect {
    fn from(message: &str) -> Self {
        Self::Message(message.into())
    }
}

impl fmt::Display for Disconnect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(message) => f.write_str(message),
            Self::DevicePolicy => DevicePolicyStop.fmt(f),
        }
    }
}
