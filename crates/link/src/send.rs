use crate::{
    Answer, Ask, Channel, Error, Has, Identity, Key, Offer,
    content::{CHUNK, END, Packer, STOPPED, hash_start},
};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    net::{SocketAddr, TcpStream},
    path::Path,
    sync::mpsc::{SyncSender, sync_channel},
    time::Duration,
};

/// More than anyone copies, and well within one message even with everything escaped.
const MOST_TEXT: usize = 500_000;

/// How long either side may take to look through what's there already.
pub(crate) const CHECKING: Duration = Duration::from_secs(180);

/// A file to send. Phones give files already opened, without a path.
pub struct Source {
    pub name: String,
    pub file: File,
}

impl Source {
    pub fn open(path: &Path) -> Result<Self, Error> {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Ok(Source { name, file: File::open(path)? })
    }
}

fn connect(to: &Key, at: SocketAddr, me: &Identity) -> Result<Channel<TcpStream>, Error> {
    let stream = TcpStream::connect_timeout(&at, Duration::from_secs(5))?;
    crate::receive::set_up(&stream)?;
    let channel = Channel::open(stream, me)?;
    if channel.peer != *to {
        return Err(Error::WrongDevice);
    }
    Ok(channel)
}

/// Sends copied text to a paired device.
pub fn send_text(text: &str, to: &Key, at: SocketAddr, me: &Identity) -> Result<(), Error> {
    if text.len() > MOST_TEXT {
        return Err(Error::Refused("That's too much text to copy. Send it as a file.".into()));
    }
    let mut channel = connect(to, at, me)?;
    channel.say(&Ask::Text { text: text.into() })?;
    hear_yes(&mut channel)
}

/// Sends files to a paired device, or what's missing there of them. `progress` gets the bytes sent and those there are in all, and
/// stops everything by answering `false`.
pub fn send(
    files: Vec<Source>,
    to: &Key,
    at: SocketAddr,
    me: &Identity,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<(), Error> {
    let mut opened = Vec::new();
    for Source { name, file } in files {
        let about = file.metadata()?;
        if !about.is_file() {
            return Err(Error::Refused(format!("{name} isn't a file")));
        }
        opened.push((file, Offer { name, size: about.len() }));
    }
    let mut channel = connect(to, at, me)?;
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
    let mut sent = starts.iter().sum();
    std::thread::scope(|scope| {
        let (packs, packed) = sync_channel(AHEAD);
        scope.spawn(move || {
            if let Err(error) = pack(opened, starts, &packs) {
                // Unless nobody listens any more.
                packs.send(Err(error)).ok();
            }
        });
        // Ends when there's no more to pack. Leaving early ends the packing too.
        for piece in packed {
            let (piece, of_file) = piece?;
            channel.write(&piece)?;
            if of_file > 0 {
                sent += of_file;
                if !progress(sent, total) {
                    channel.write(STOPPED).ok();
                    return Err(Error::Stopped);
                }
            }
        }
        channel.write(END)
    })?;
    // Only once it's all on the other device's disk.
    hear_yes(&mut channel)
}

/// How many pieces wait to be sent, or written: 2 MB.
pub(crate) const AHEAD: usize = 32;

/// A piece, and how many bytes of a file are done with it.
type Packed = Result<(Vec<u8>, u64), Error>;

fn pack(files: Vec<(File, Offer)>, starts: Vec<u64>, packs: &SyncSender<Packed>) -> Result<(), Error> {
    let mut packer = Packer::new()?;
    let mut chunk = vec![0; CHUNK];
    let give = |piece, of_file| packs.send(Ok((piece, of_file))).map_err(|_| Error::Stopped);
    for ((mut file, offer), start) in files.into_iter().zip(starts) {
        packer.start();
        let mut left = offer.size - start;
        while left > 0 {
            let wanted = left.min(CHUNK as u64) as usize;
            let got = file.read(&mut chunk[..wanted])?;
            if got == 0 {
                return Err(Error::Refused(format!("{} got shorter while it was sent", offer.name)));
            }
            // The chunk counts as sent with its last piece, which is known once there's another.
            let mut last = None;
            packer.pack(&chunk[..got], |piece| last.replace(piece).map_or(Ok(()), |piece| give(piece, 0)))?;
            if let Some(piece) = last {
                give(piece, got as u64)?;
            }
            left -= got as u64;
        }
    }
    Ok(())
}

fn hear_yes(channel: &mut Channel<TcpStream>) -> Result<(), Error> {
    match channel.hear()? {
        Answer::Yes => Ok(()),
        Answer::No { why } => Err(Error::Refused(crate::pair::shown_name(&why))),
    }
}
