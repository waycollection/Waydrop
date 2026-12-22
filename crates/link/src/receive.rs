use crate::{Answer, Ask, Channel, Device, Error, Identity, Offer, Paired};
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
    let offers = match channel.hear()? {
        Ask::Pair { name, kind, promise } => {
            let device = Device { key: channel.peer, name: crate::pair::shown_name(&name), kind };
            // The person reads the number and looks at the other screen.
            channel.stream().set_read_timeout(Some(Duration::from_secs(120)))?;
            return Ok(Received::Pairing(Box::new(channel), Asked { device, name, promise }));
        }
        Ask::Send { files } => files,
    };
    let Some(from) = paired.find(&channel.peer).cloned() else {
        let why = "These devices aren't paired";
        channel.say(&Answer::No { why: why.into() })?;
        return Err(Error::Refused(why.into()));
    };
    let Some(total) = offers.iter().try_fold(0u64, |sum, offer| sum.checked_add(offer.size)) else {
        return Err(Error::Broken("files larger than there can be"));
    };
    fs::create_dir_all(folder)?;
    channel.say(&Answer::Yes)?;

    let (mut got, mut files) = (0, Vec::new());
    for offer in offers {
        match take(&mut channel, &offer, folder, |more| {
            got += more;
            progress(&from, got, total)
        }) {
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
    channel.say(&Answer::Yes)?;
    Ok(Received::Files { from, files })
}

/// A file on its way, removed again unless it arrives whole.
struct Unfinished(PathBuf);

impl Drop for Unfinished {
    fn drop(&mut self) {
        fs::remove_file(&self.0).ok();
    }
}

fn take(
    channel: &mut Channel<TcpStream>,
    offer: &Offer,
    folder: &Path,
    mut progress: impl FnMut(u64) -> bool,
) -> Result<PathBuf, Error> {
    use io::Write;
    let name = safe_name(&offer.name);
    let (mut file, path) = new_file(folder, &format!(".{name}.waydrop"))?;
    let unfinished = Unfinished(path);
    let mut left = offer.size;
    while left > 0 {
        let piece = channel.read()?;
        if piece.is_empty() || piece.len() as u64 > left {
            return Err(Error::Broken("a file of another size than it said"));
        }
        file.write_all(piece)?;
        let more = piece.len() as u64;
        left -= more;
        if !progress(more) {
            return Err(Error::Stopped);
        }
    }
    file.sync_all()?;
    drop(file);
    // Takes the name first, empty, so that nothing that's there is ever replaced.
    let (_, place) = new_file(folder, &name)?;
    if let Err(error) = fs::rename(&unfinished.0, &place) {
        fs::remove_file(&place).ok();
        return Err(error.into());
    }
    Ok(place)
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
    /// Leaves room for " (9999)" and the ending of an unfinished one, within the usual 255.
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
