use crate::{Answer, Ask, Channel, Error, Identity, Key, Offer, channel::PIECE};
use std::{
    fs::File,
    io::Read,
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    time::Duration,
};

/// Sends files to a paired device. `progress` gets the bytes sent and those there are in all, and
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

    let total = opened.iter().map(|(_, offer)| offer.size).sum();
    let (mut sent, mut piece) = (0, vec![0; PIECE]);
    for (mut file, offer) in opened {
        let mut left = offer.size;
        while left > 0 {
            let wanted = left.min(PIECE as u64) as usize;
            let got = file.read(&mut piece[..wanted])?;
            if got == 0 {
                return Err(Error::Refused(format!("{} got shorter while it was sent", offer.name)));
            }
            channel.write(&piece[..got])?;
            left -= got as u64;
            sent += got as u64;
            if !progress(sent, total) {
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
