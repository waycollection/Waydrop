use crate::{
    Answer, Ask, Channel, Device, Error, Has, Identity, Key, Offer, Paired,
    content::{END, Unpacker, hash_start},
    send::AHEAD,
};
use std::{
    fs, io,
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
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
/// replace one that's there. `progress` is as in [`crate::send`], with what's being sent.
pub fn receive(
    stream: TcpStream,
    me: &Identity,
    paired: &Paired,
    folder: &Path,
    mut progress: impl FnMut(&Device, &[Offer], u64, u64) -> bool + Send,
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

    let mut got = starts.iter().sum();
    let files = std::thread::scope(|scope| {
        let (gives, pieces) = sync_channel(AHEAD);
        let (from, offers) = (&from, &offers);
        let writer = scope.spawn(move || {
            write(pieces, offers, starts, &from.key, folder, |more| {
                got += more;
                progress(from, offers, got, total)
            })
        });
        // Reads until the end, the connection breaks, or the writer gives up.
        let broke = loop {
            match channel.read() {
                Ok(piece) => {
                    let is_end = piece == END;
                    if gives.send(piece.to_vec()).is_err() || is_end {
                        break None;
                    }
                }
                Err(error) => break Some(error),
            }
        };
        drop(gives);
        match (writer.join().expect("the writer doesn't panic"), broke) {
            (Err(Error::Io(error)), Some(broke)) if error.kind() == io::ErrorKind::UnexpectedEof => Err(broke),
            (Err(Error::Io(error)), _) => {
                // This side's fault, so the other should hear it: a full disk, mostly.
                channel.say(&Answer::No { why: error.to_string() }).ok();
                Err(Error::Io(error))
            }
            (result, _) => result,
        }
    })?;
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

/// Up to this size, files are written once they're all there, many at a time. On phones every step
/// with a file takes a while, whatever its size, but many can go on at once.
const SMALL: u64 = 256 << 10;
const WRITERS: usize = 16;

/// A small file, all of it, and which one it is.
type Small = (usize, String, Vec<u8>);

/// Unpacks and writes all the files.
fn write(
    pieces: Receiver<Vec<u8>>,
    offers: &[Offer],
    starts: Vec<u64>,
    from: &Key,
    folder: &Path,
    progress: impl FnMut(u64) -> bool,
) -> Result<Vec<PathBuf>, Error> {
    let small = offers.iter().filter(|offer| offer.size <= SMALL).count();
    let (gives, waits) = sync_channel::<Small>(WRITERS);
    let waits = Mutex::new(waits);
    let written = Mutex::new(Vec::new());
    let write_some = || -> Result<(), Error> {
        loop {
            // Ends when there won't be any more.
            let Ok((at, name, content)) = waits.lock().unwrap().recv() else { return Ok(()) };
            let (file, path) = new_file(folder, &name)?;
            if let Err(error) = io::Write::write_all(&mut &file, &content).and_then(|()| file.sync_all()) {
                fs::remove_file(&path).ok();
                return Err(error.into());
            }
            written.lock().unwrap().push((at, path));
        }
    };
    let mut files = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..small.min(WRITERS)).map(|_| scope.spawn(write_some)).collect();
        let files = unpack(pieces, offers, starts, from, folder, gives, progress);
        // What a writer says comes first: without one left, unpacking stops with less to say.
        writers.into_iter().try_for_each(|writer| writer.join().expect("writers don't panic"))?;
        files
    })?;
    files.extend(written.into_inner().unwrap());
    files.sort_by_key(|(at, _)| *at);
    Ok(files.into_iter().map(|(_, path)| path).collect())
}

/// Unpacks everything in the order it comes. Small files go to `writers`, and the others are
/// written here.
fn unpack(
    pieces: Receiver<Vec<u8>>,
    offers: &[Offer],
    starts: Vec<u64>,
    from: &Key,
    folder: &Path,
    writers: SyncSender<Small>,
    mut progress: impl FnMut(u64) -> bool,
) -> Result<Vec<(usize, PathBuf)>, Error> {
    let (mut files, mut unpacker) = (Vec::new(), Unpacker::new()?);
    for (at, (offer, start)) in offers.iter().zip(starts).enumerate() {
        let name = safe_name(&offer.name);
        if start == offer.size && start > 0 && has_whole(folder, &name, start) {
            files.push((at, folder.join(name)));
        } else if offer.size <= SMALL && start == 0 {
            let mut content = Vec::with_capacity(offer.size as usize);
            while (content.len() as u64) < offer.size {
                let piece = pieces.recv().map_err(|_| broken_off())?;
                unpacker.unpack(&piece, |part| {
                    if (content.len() + part.len()) as u64 > offer.size {
                        return Err(Error::Broken("a file of another size than it said"));
                    }
                    content.extend_from_slice(part);
                    if progress(part.len() as u64) { Ok(()) } else { Err(Error::Stopped) }
                })?;
            }
            writers.send((at, name, content)).map_err(|_| Error::Stopped)?;
        } else {
            files.push((at, take(&pieces, &mut unpacker, offer, start, from, folder, &mut progress)?));
        }
    }
    // What's left of the stream has nothing in it any more.
    loop {
        let piece = pieces.recv().map_err(|_| broken_off())?;
        if piece == END {
            return Ok(files);
        }
        unpacker.unpack(&piece, |_| Err(Error::Broken("more than it said")))?;
    }
}

fn broken_off() -> Error {
    Error::Io(io::ErrorKind::UnexpectedEof.into())
}

fn take(
    pieces: &Receiver<Vec<u8>>,
    unpacker: &mut Unpacker,
    offer: &Offer,
    start: u64,
    from: &Key,
    folder: &Path,
    progress: &mut impl FnMut(u64) -> bool,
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
    let mut result = Ok(());
    while left > 0 && result.is_ok() {
        // A connection that breaks leaves what came until then, to go on from another time.
        let piece = pieces.recv().map_err(|_| broken_off())?;
        result = unpacker.unpack(&piece, |part| {
            let more = part.len() as u64;
            left = left.checked_sub(more).ok_or(Error::Broken("a file of another size than it said"))?;
            file.write_all(part)?;
            if progress(more) { Ok(()) } else { Err(Error::Stopped) }
        });
    }
    // The sender is only told that it's here once it's on the disk for good.
    let result = result.and_then(|()| Ok(file.sync_all()?));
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
