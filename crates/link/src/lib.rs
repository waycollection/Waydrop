//! Waydrop without its screens: finds other devices on the network, pairs with them once, and
//! sends files between paired ones.
//!
//! Everything between two devices goes through the Noise protocol (`XX`), so it's encrypted and
//! each side knows the other by its key. Pairing is what makes a key trusted: see [`pair`].

mod channel;
mod device;
mod find;
mod pair;
mod receive;
mod send;

pub use channel::Channel;
pub use device::{Device, Identity, Key, Kind, Paired};
pub use find::{Finder, Found};
pub use pair::{accept_pairing, pair};
pub use receive::{Asked, Received, listen, receive, safe_name};
pub use send::send;

use serde::{Deserialize, Serialize};

/// Why something between two devices didn't work out.
#[derive(Debug)]
pub enum Error {
    /// The network, or a file.
    Io(std::io::Error),
    /// What came isn't what a Waydrop would send, or someone changed it on its way.
    Broken(&'static str),
    /// Another device answered than the one that was meant.
    WrongDevice,
    /// The other device doesn't want it, and says why.
    Refused(String),
    /// Stopped here, by the person or the app.
    Stopped,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Io(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                write!(f, "the other device stopped answering")
            }
            Error::Io(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => write!(f, "the other device hung up"),
            Error::Io(error) => write!(f, "{error}"),
            Error::Broken(what) => write!(f, "what the other device sent can't be read: {what}"),
            Error::WrongDevice => write!(f, "a different device answered"),
            Error::Refused(why) => write!(f, "{why}"),
            Error::Stopped => write!(f, "stopped"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Io(error)
    }
}

impl From<snow::Error> for Error {
    fn from(_: snow::Error) -> Self {
        Error::Broken("the encryption doesn't match")
    }
}

/// The first thing said on a new channel: what it's for.
#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Ask {
    Pair { name: String, kind: Kind, promise: [u8; 32] },
    Send { files: Vec<Offer> },
}

/// A file about to be sent.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub name: String,
    pub size: u64,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Answer {
    Yes,
    No { why: String },
}
