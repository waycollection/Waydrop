//! An encrypted connection between two devices.

use crate::{Error, Identity, Key};
use serde::{Serialize, de::DeserializeOwned};
use std::io::{Read, Write};

const NOISE: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";
const PROLOGUE: &[u8] = b"waydrop 3";
/// The most Noise puts in one message, and how much of it is its own.
const MESSAGE: usize = 65535;
const TAG: usize = 16;
/// What goes before each message: how long it is.
const LENGTH: usize = 2;
/// The most content that goes in one message.
pub(crate) const PIECE: usize = MESSAGE - TAG;

pub(crate) fn noise() -> snow::Builder<'static> {
    snow::Builder::new(NOISE.parse().expect("a Noise pattern"))
}

/// An encrypted connection. Whoever is at the other end has [`Channel::peer`]'s private key;
/// whether that's a device to trust is for the caller to check.
pub struct Channel<S> {
    stream: S,
    noise: snow::TransportState,
    pub peer: Key,
    /// The same at both ends, and different for every connection.
    pub(crate) fingerprint: Vec<u8>,
    sealed: Vec<u8>,
    opened: Vec<u8>,
}

impl<S: Read + Write> Channel<S> {
    /// The side that connects.
    pub fn open(stream: S, me: &Identity) -> Result<Self, Error> {
        let noise = noise().local_private_key(&me.private)?.prologue(PROLOGUE)?.build_initiator()?;
        Self::shake_hands(stream, noise)
    }

    /// The side that was connected to.
    pub fn accept(stream: S, me: &Identity) -> Result<Self, Error> {
        let noise = noise().local_private_key(&me.private)?.prologue(PROLOGUE)?.build_responder()?;
        Self::shake_hands(stream, noise)
    }

    fn shake_hands(mut stream: S, mut noise: snow::HandshakeState) -> Result<Self, Error> {
        let mut sealed = vec![0; LENGTH + MESSAGE];
        let mut opened = vec![0; MESSAGE];
        while !noise.is_handshake_finished() {
            if noise.is_my_turn() {
                let length = noise.write_message(&[], &mut sealed[LENGTH..])?;
                write_frame(&mut stream, &mut sealed, length)?;
            } else {
                let length = read_frame(&mut stream, &mut sealed)?;
                // The first thing that fails between versions that don't know each other.
                noise.read_message(&sealed[..length], &mut opened).map_err(|_| Error::Broken("is Waydrop up to date on both?"))?;
            }
        }
        let peer = noise.get_remote_static().and_then(|key| key.try_into().ok()).ok_or(Error::Broken("it has no key"))?;
        let fingerprint = noise.get_handshake_hash().to_vec();
        Ok(Channel { stream, noise: noise.into_transport_mode()?, peer: Key(peer), fingerprint, sealed, opened })
    }

    /// Sends up to [`PIECE`] bytes.
    pub(crate) fn write(&mut self, content: &[u8]) -> Result<(), Error> {
        let length = self.noise.write_message(content, &mut self.sealed[LENGTH..])?;
        write_frame(&mut self.stream, &mut self.sealed, length)
    }

    pub(crate) fn read(&mut self) -> Result<&[u8], Error> {
        let length = read_frame(&mut self.stream, &mut self.sealed)?;
        let length = self.noise.read_message(&self.sealed[..length], &mut self.opened)?;
        Ok(&self.opened[..length])
    }

    /// Sends a message of any length, its size first.
    pub(crate) fn say(&mut self, message: &impl Serialize) -> Result<(), Error> {
        let text = serde_json::to_vec(message).map_err(|_| Error::Broken("a message can't be written"))?;
        self.write(&(text.len() as u32).to_be_bytes())?;
        text.chunks(PIECE).try_for_each(|piece| self.write(piece))
    }

    pub(crate) fn hear<T: DeserializeOwned>(&mut self) -> Result<T, Error> {
        /// Room for the names of thousands of files; more is no Waydrop.
        const MOST: usize = 4 << 20;
        let size = u32::from_be_bytes(self.read()?.try_into().map_err(|_| Error::Broken("a message without its size"))?) as usize;
        if size > MOST {
            return Err(Error::Broken("a message that's far too long"));
        }
        let mut text = Vec::new();
        while text.len() < size {
            let piece = self.read()?;
            if piece.is_empty() {
                return Err(Error::Broken("an empty piece"));
            }
            text.extend_from_slice(piece);
        }
        if text.len() != size {
            return Err(Error::Broken("a message longer than it said"));
        }
        serde_json::from_slice(&text).map_err(|_| Error::Broken("a message it doesn't know"))
    }

    pub(crate) fn stream(&self) -> &S {
        &self.stream
    }
}

/// Sends the message of `length` bytes that follows the room for its length, all at once: apart,
/// each length would go out as a packet of its own.
fn write_frame(stream: &mut impl Write, frame: &mut [u8], length: usize) -> Result<(), Error> {
    frame[..LENGTH].copy_from_slice(&(length as u16).to_be_bytes());
    stream.write_all(&frame[..LENGTH + length])?;
    Ok(stream.flush()?)
}

fn read_frame(stream: &mut impl Read, into: &mut [u8]) -> Result<usize, Error> {
    let mut length = [0; 2];
    stream.read_exact(&mut length)?;
    let length = u16::from_be_bytes(length) as usize;
    stream.read_exact(&mut into[..length])?;
    Ok(length)
}
