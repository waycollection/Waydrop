use crate::{
    Answer, Ask, Channel, Device, Error, Has, Identity, Key, Offer, Paired,
    content::{Unpacker, hash_start},
};
use std::{
    fs, io,
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

/// Someone wants to pair: goes to [`crate::accept_pairing`], if this device is up for it.
#[derive(Debug)]
pub struct Asked {
    pub device: Device,
    /// As it was sent, not as it's shown.
    pub(crate) name: String,
    pub(crate) promise: [u8; 32],
}

/// What a connection turned out to be.
pub enum Received {
    /// Files that are in the folder now.
    Files { from: Device, files: Vec<PathBuf> },
    /// Something that was copied there.
    Text { from: Device, text: String },
    /// A wish to pair, with the channel to answer it on.
    Pairing(Box<Channel<TcpStream>>, Asked),
}

/// Where other devices connect to. Port 0 takes any that's free.
pub fn listen(port: u16) -> io::Result<TcpListener> {
    TcpListener::bind(("0.0.0.0", port))
}

/// Nobody waits forever for a device that went away.
pub(crate) fn set_up(stream: &TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    stream.set_write_timeout(Some(Duration::from_secs(20)))
}

/// Takes what comes over one connection. Files are only taken from paired devices, and never
/// replace one that's there. `progress` is as in [`crate::send`].
pub fn receive(
    stream: TcpStream,
    me: &Identity,
    paired: &Paired,
    folder: &Path,
    mut progress: impl FnMut(&Device, u64, u64) -> bool,
) -> Result<Received, Error> {
    set_up(&stream)?;
    let mut channel = Channel::accept(stream, me)?;
    let what = match channel.hear()? {
        Ask::Pair { name, kind, promise } => {
            let device = Device { key: channel.peer, name: crate::pair::shown_name(&name), kind };
            // The person reads the number and looks at the other screen.
            channel.stream().set_read_timeout(Some(Duration::from_secs(120)))?;
            return Ok(Received::Pairing(Box::new(channel), Asked { device, name, promise }));
        }
        what => what,
    };
    let Some(from) = paired.find(&channel.peer).cloned() else {
        let why = "These devices aren't paired";
        channel.say(&Answer::No { why: why.into() })?;
        return Err(Error::Refused(why.into()));
    };
    let offers = match what {
        Ask::Send { files } => files,
        Ask::Text { text } => {
            channel.say(&Answer::Yes)?;
            return Ok(Received::Text { from, text });
        }
        Ask::Pair { .. } => unreachable!("answered above"),
    };
    let Some(total) = offers.iter().try_fold(0u64, |sum, offer| sum.checked_add(offer.size)) else {
        return Err(Error::Broken("files larger than there can be"));
    };
    fs::create_dir_all(folder)?;
    channel.say(&Answer::Yes)?;

    let mut has = Vec::new();
    for offer in &offers {
        has.push(what_is_there(folder, offer, &from.key).unwrap_or_default());
    }
    channel.say(&has)?;
    channel.stream().set_read_timeout(Some(crate::send::CHECKING))?;
    let starts: Vec<u64> = channel.hear()?;
    set_up(channel.stream())?;
    if starts.len() != offers.len() || starts.iter().zip(&has).any(|(start, has)| *start != 0 && *start != has.bytes) {
        return Err(Error::Broken("it goes on from somewhere else"));
    }

    let (mut got, mut files, mut unpacker) = (starts.iter().sum(), Vec::new(), Unpacker::new()?);
    for (offer, start) in offers.iter().zip(starts) {
        let name = safe_name(&offer.name);
        if start == offer.size && start > 0 && has_whole(folder, &name, start) {
            files.push(folder.join(name));
            continue;
        }
        let took = take(&mut channel, &mut unpacker, offer, start, &from.key, folder, |more| {
            got += more;
            progress(&from, got, total)
        });
        match took {
            Ok(path) => files.push(path),
            Err(error) => {
                // Where it's this side's fault, the other should hear it: a full disk, mostly.
                if let Error::Io(error) = &error {
                    channel.say(&Answer::No { why: error.to_string() }).ok();
                }
                return Err(error);
            }
        }
    }
    // Together at the end: one at a time, thousands of small files would take minutes.
    for path in &files {
        fs::File::open(path)?.sync_all()?;
    }
    channel.say(&Answer::Yes)?;
    Ok(Received::Files { from, files })
}

/// Where a file is until all of it has come. The same one is found again when the same device
/// offers it again.
fn unfinished_path(folder: &Path, offer: &Offer, from: &Key) -> PathBuf {
    let from = String::from(*from);
    folder.join(format!(".{}.{}-{:x}.waydrop", safe_name(&offer.name), &from[..8], offer.size))
}

fn has_whole(folder: &Path, name: &str, size: u64) -> bool {
    fs::symlink_metadata(folder.join(name)).is_ok_and(|about| about.is_file() && about.len() == size)
}

/// The file itself if there's one of that name and size, or the part of it from another time.
fn what_is_there(folder: &Path, offer: &Offer, from: &Key) -> io::Result<Has> {
    let name = safe_name(&offer.name);
    let path = if has_whole(folder, &name, offer.size) { folder.join(name) } else { unfinished_path(folder, offer, from) };
    let mut file = fs::File::open(path)?;
    let bytes = file.metadata()?.len().min(offer.size);
    Ok(Has { bytes, hash: hash_start(&mut file, bytes)? })
}

fn take(
    channel: &mut Channel<TcpStream>,
    unpacker: &mut Unpacker,
    offer: &Offer,
    start: u64,
    from: &Key,
    folder: &Path,
    mut progress: impl FnMut(u64) -> bool,
) -> Result<PathBuf, Error> {
    use io::{Seek, Write};
    let path = unfinished_path(folder, offer, from);
    let mut file = fs::OpenOptions::new().write(true).create(true).truncate(false).open(&path)?;
    // Some folders on phones can't be locked in: only a lock someone holds counts.
    if let Err(fs::TryLockError::WouldBlock) = file.try_lock() {
        return Err(Error::Refused(format!("{} is already on its way", safe_name(&offer.name))));
    }
    file.set_len(start)?;
    file.seek(io::SeekFrom::Start(start))?;
    let mut left = offer.size - start;
    let result = loop {
        if left == 0 {
            break Ok(());
        }
        // A connection that breaks leaves what came until then, to go on from another time.
        let piece = match channel.read() {
            Ok(piece) => piece,
            Err(error) => return Err(error),
        };
        let part = match unpacker.unpack(piece) {
            Ok(part) if part.is_empty() || part.len() as u64 > left => break Err(Error::Broken("a file of another size than it said")),
            Ok(part) => part,
            Err(error) => break Err(error),
        };
        if let Err(error) = file.write_all(part) {
            break Err(error.into());
        }
        let more = part.len() as u64;
        left -= more;
        if !progress(more) {
            break Err(Error::Stopped);
        }
    };
    drop(file);
    let result = result.and_then(|()| {
        // Takes the name first, empty, so that nothing that's there is ever replaced.
        let (_, place) = new_file(folder, &safe_name(&offer.name))?;
        if let Err(error) = fs::rename(&path, &place) {
            fs::remove_file(&place).ok();
            return Err(error.into());
        }
        Ok(place)
    });
    if result.is_err() {
        fs::remove_file(&path).ok();
    }
    result
}

/// A new file in the folder: `name`, or "name (2)" and so on where that's taken.
fn new_file(folder: &Path, name: &str) -> io::Result<(fs::File, PathBuf)> {
    let (stem, extension) = match name.rfind('.') {
        Some(at) if at > 0 => name.split_at(at),
        _ => (name, ""),
    };
    for count in 1..10_000 {
        let path = folder.join(if count == 1 { name.to_string() } else { format!("{stem} ({count}){extension}") });
        match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("there are too many files called {name}")))
}

/// Characters that aren't seen, and those that turn the text around: with them a program can look
/// like a picture ("photo\u{202e}gpj.exe").
pub(crate) fn is_hidden(c: char) -> bool {
    c.is_control() || matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// A name another device gave a file, as a name in one folder on this one: no way out of the
/// folder, nothing hidden, not too long.
pub fn safe_name(name: &str) -> String {
    /// Leaves room for " (9999)" and for what an unfinished one has around it, within the usual
    /// 255.
    const LONGEST: usize = 200;
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name.chars().filter(|c| !is_hidden(*c)).map(|c| if r#"<>:"|?*"#.contains(c) { '_' } else { c }).collect();
    let name = name.trim().trim_start_matches('.').trim_end_matches(['.', ' ']);
    if name.is_empty() {
        return "file".into();
    }
    if name.len() <= LONGEST {
        return name.into();
    }
    let extension = name.rfind('.').map(|at| &name[at..]).filter(|extension| extension.len() <= 20).unwrap_or("");
    let mut end = LONGEST - extension.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{extension}", &name[..end])
}
