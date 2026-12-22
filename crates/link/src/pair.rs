//! Pairing: how two devices come to trust each other's keys.
//!
//! Someone between the two could shake hands with each of them as if it were the other. Both
//! screens then show a number worked out from the connection itself, and the person sees that
//! they differ. As the number is short, that alone could be got around by trying connections
//! until the numbers match. So the side that asks first promises its random part (a hash of it),
//! and shows it only after the other gave theirs: nobody can choose their part knowing the rest,
//! which leaves one guess in a million, once.
//!
//! Neither side trusts the other before the person accepted on both. Accepting also sends the
//! whole hash the number is short for, so both have to have seen the very same things: keys,
//! random parts, names.

use crate::{Ask, Channel, Device, Error, Kind};
use blake2::{Blake2s256, Digest};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

#[derive(Serialize, Deserialize)]
struct Reply {
    name: String,
    kind: Kind,
    random: [u8; 32],
}

/// The side that asks. `is_same` shows the number and answers whether the other screen has it too.
pub fn pair<S: Read + Write>(
    channel: &mut Channel<S>,
    name: &str,
    kind: Kind,
    is_same: impl FnOnce(&str, &str) -> bool,
) -> Result<Device, Error> {
    let random = random()?;
    channel.say(&Ask::Pair { name: name.into(), kind, promise: promise(&random) })?;
    let reply: Reply = channel.hear()?;
    channel.say(&random)?;
    let agreed = agreement(&channel.fingerprint, [&random, &reply.random], [(name, kind), (&reply.name, reply.kind)]);
    let device = Device { key: channel.peer, name: shown_name(&reply.name), kind: reply.kind };
    agree(channel, device, agreed, is_same)
}

/// The side that was asked, with what [`crate::listen`] or [`crate::receive`] got.
pub fn accept_pairing<S: Read + Write>(
    channel: &mut Channel<S>,
    asked: crate::Asked,
    name: &str,
    kind: Kind,
    is_same: impl FnOnce(&str, &str) -> bool,
) -> Result<Device, Error> {
    let crate::Asked { device, name: their_name, promise: promised } = asked;
    let mine = random()?;
    channel.say(&Reply { name: name.into(), kind, random: mine })?;
    let theirs: [u8; 32] = channel.hear()?;
    if promise(&theirs) != promised {
        return Err(Error::Broken("it didn't keep its promise"));
    }
    let agreed = agreement(&channel.fingerprint, [&theirs, &mine], [(&their_name, device.kind), (name, kind)]);
    agree(channel, device, agreed, is_same)
}

/// What the person said, with the hash they said it about.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Accept { agreed: [u8; 32] },
    Decline,
}

fn agree<S: Read + Write>(
    channel: &mut Channel<S>,
    device: Device,
    agreed: [u8; 32],
    is_same: impl FnOnce(&str, &str) -> bool,
) -> Result<Device, Error> {
    if !is_same(&number(&agreed), &device.name) {
        channel.say(&Verdict::Decline)?;
        return Err(Error::Stopped);
    }
    channel.say(&Verdict::Accept { agreed })?;
    match channel.hear()? {
        Verdict::Accept { agreed: theirs } if theirs == agreed => Ok(device),
        Verdict::Accept { .. } => Err(Error::Broken("the two devices don't agree")),
        Verdict::Decline => Err(Error::Refused(format!("{} didn't accept", device.name))),
    }
}

fn random() -> Result<[u8; 32], Error> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|_| Error::Broken("the system gives no random numbers"))?;
    Ok(random)
}

fn promise(random: &[u8; 32]) -> [u8; 32] {
    Blake2s256::new().chain_update(b"waydrop promise").chain_update(random).finalize().into()
}

/// Everything the two sides have to have in common. The side that asked is always first.
fn agreement(fingerprint: &[u8], random: [&[u8; 32]; 2], names: [(&str, Kind); 2]) -> [u8; 32] {
    let mut hash = Blake2s256::new().chain_update(b"waydrop agreement").chain_update(fingerprint);
    for part in random {
        hash.update(part);
    }
    for (name, kind) in names {
        // With its length, so that no two pairs of names look alike.
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name);
        hash.update([kind as u8]);
    }
    hash.finalize().into()
}

/// The hash as six digits, for people: "482 193".
fn number(agreed: &[u8; 32]) -> String {
    let number = u64::from_be_bytes(agreed[..8].try_into().unwrap()) % 1_000_000;
    format!("{:03} {:03}", number / 1000, number % 1000)
}

/// A device's name as it can be shown: one short line.
pub(crate) fn shown_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !crate::receive::is_hidden(*c)).take(40).collect();
    match name.trim() {
        "" => "Unnamed device".into(),
        name => name.into(),
    }
}
