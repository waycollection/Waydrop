use crate::{
    Answer, Ask, Channel, Error, Has, Identity, Key, Offer,
    content::{PART, Packer, STOPPED, hash_start},
};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    time::Duration,
};

/// How long either side may take to look through what's there already.
pub(crate) const CHECKING: Duration = Duration::from_secs(180);

/// Sends files to a paired device, or what's missing there of them. `progress` gets the bytes sent and those there are in all, and
/// stops everything by answering `false`.
pub fn send(
    files: &[PathBuf],
    to: &Key,
    at: SocketAddr,
    me: &Identity,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<(), Error> {
    let mut opened = Vec::new();
    for path in files {
        let file = File::open(path)?;
        let about = file.metadata()?;
        if !about.is_file() {
            return Err(Error::Refused(format!("{} isn't a file", path.display())));
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        opened.push((file, Offer { name, size: about.len() }));
    }
    let stream = TcpStream::connect_timeout(&at, Duration::from_secs(5))?;
    crate::receive::set_up(&stream)?;
    let mut channel = Channel::open(stream, me)?;
    if channel.peer != *to {
        return Err(Error::WrongDevice);
    }
    channel.say(&Ask::Send { files: opened.iter().map(|(_, offer)| offer.clone()).collect() })?;
    hear_yes(&mut channel)?;

    // Looking through large files that it has already can take it a while, and this side too.
    channel.stream().set_read_timeout(Some(CHECKING))?;
    let has: Vec<Has> = channel.hear()?;
    if has.len() != opened.len() {
        return Err(Error::Broken("an answer about other files"));
    }
    let mut starts = Vec::new();
    for ((file, offer), has) in opened.iter_mut().zip(has) {
        let is_same = has.bytes > 0 && has.bytes <= offer.size && hash_start(file, has.bytes)? == has.hash;
        let start = if is_same { has.bytes } else { 0 };
        file.seek(SeekFrom::Start(start))?;
        starts.push(start);
    }
    channel.say(&starts)?;

    let total = opened.iter().map(|(_, offer)| offer.size).sum();
    let (mut sent, mut part, mut packer) = (starts.iter().sum(), vec![0; PART], Packer::new()?);
    for ((mut file, offer), start) in opened.into_iter().zip(starts) {
        packer.start();
        let mut left = offer.size - start;
        while left > 0 {
            let wanted = left.min(PART as u64) as usize;
            let got = file.read(&mut part[..wanted])?;
            if got == 0 {
                return Err(Error::Refused(format!("{} got shorter while it was sent", offer.name)));
            }
            channel.write(packer.pack(&part[..got]))?;
            left -= got as u64;
            sent += got as u64;
            if !progress(sent, total) {
                channel.write(STOPPED).ok();
                return Err(Error::Stopped);
            }
        }
    }
    // Only once it's all on the other device's disk.
    hear_yes(&mut channel)
}

fn hear_yes(channel: &mut Channel<TcpStream>) -> Result<(), Error> {
    match channel.hear()? {
        Answer::Yes => Ok(()),
        Answer::No { why } => Err(Error::Refused(crate::pair::shown_name(&why))),
    }
}
