use std::{
    fs,
    net::{SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    sync::mpsc,
    thread,
};
use waydrop_link::*;

struct Side {
    me: Identity,
    folder: PathBuf,
}

fn side(name: &str) -> Side {
    let folder = std::env::temp_dir().join(format!("waydrop-test-{}-{name}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    Side { me: Identity::new(), folder }
}

impl Drop for Side {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.folder).ok();
    }
}

fn open(files: &[PathBuf]) -> Vec<Source> {
    files.iter().map(|path| Source::open(path).unwrap()).collect()
}

fn here(listener: &TcpListener) -> SocketAddr {
    ([127, 0, 0, 1], listener.local_addr().unwrap().port()).into()
}

fn device(side: &Side, name: &str) -> Device {
    Device { key: side.me.key, name: name.into(), kind: Kind::Phone }
}

/// Pairs over a real connection. Each side answers as told; gives both results and both numbers.
fn paired(asking_accepts: bool, asked_accepts: bool) -> (Result<Device, Error>, Result<Device, Error>, String, String) {
    let (phone, desktop) = (Identity::new(), Identity::new());
    let listener = listen(0).unwrap();
    let at = here(&listener);
    let asked = thread::spawn(move || {
        let mut seen = String::new();
        let result = match receive(listener.accept().unwrap().0, &desktop, &Paired::default(), &std::env::temp_dir(), |_, _, _, _| true) {
            Ok(Received::Pairing(mut channel, asked)) => accept_pairing(&mut channel, asked, "Desktop", Kind::Desktop, |number, name| {
                assert_eq!(name, "Phone");
                seen = number.into();
                asked_accepts
            }),
            Ok(_) => panic!("not a pairing"),
            Err(error) => Err(error),
        };
        (result, seen)
    });
    let mut seen = String::new();
    let mut channel = Channel::open(TcpStream::connect(at).unwrap(), &phone).unwrap();
    let asking = pair(&mut channel, "Phone", Kind::Phone, |number, name| {
        assert_eq!(name, "Desktop");
        seen = number.into();
        asking_accepts
    });
    let (asked, number) = asked.join().unwrap();
    (asking, asked, seen, number)
}

#[test]
fn both_accept_the_same_number() {
    let (asking, asked, one, other) = paired(true, true);
    assert_eq!(asking.unwrap().name, "Desktop");
    assert_eq!(asked.unwrap().name, "Phone");
    assert_eq!(one, other);
    assert_eq!(one.len(), 7, "six digits and a space: {one}");
}

#[test]
fn neither_is_trusted_unless_both_accept() {
    for (asking, asked) in [(true, false), (false, true), (false, false)] {
        let (one, other, ..) = paired(asking, asked);
        assert!(one.is_err() && other.is_err(), "{asking} {asked}: {one:?} {other:?}");
    }
}

/// Someone between the two, who pairs with each as if they were the other.
#[test]
fn someone_in_between_shows_as_different_numbers() {
    let (phone, desktop) = (Identity::new(), Identity::new());
    let (desktops, attackers) = (listen(0).unwrap(), listen(0).unwrap());
    let (desktop_at, attacker_at) = (here(&desktops), here(&attackers));
    let (numbers, seen) = mpsc::channel();

    let number = numbers.clone();
    let asked = thread::spawn(move || {
        let Ok(Received::Pairing(mut channel, asked)) = receive(desktops.accept().unwrap().0, &desktop, &Paired::default(), &std::env::temp_dir(), |_, _, _, _| true)
        else {
            panic!("not a pairing")
        };
        accept_pairing(&mut channel, asked, "Desktop", Kind::Desktop, |shown, _| {
            number.send(shown.to_string()).unwrap();
            true
        })
    });
    let attacker = thread::spawn(move || {
        let own = Identity::new();
        let Ok(Received::Pairing(mut to_phone, asked)) = receive(attackers.accept().unwrap().0, &own, &Paired::default(), &std::env::temp_dir(), |_, _, _, _| true)
        else {
            panic!("not a pairing")
        };
        let mut to_desktop = Channel::open(TcpStream::connect(desktop_at).unwrap(), &own).unwrap();
        let other = thread::spawn(move || pair(&mut to_desktop, "Phone", Kind::Phone, |_, _| true).is_ok());
        accept_pairing(&mut to_phone, asked, "Desktop", Kind::Desktop, |_, _| true).ok();
        other.join().unwrap()
    });
    let mut channel = Channel::open(TcpStream::connect(attacker_at).unwrap(), &phone).unwrap();
    pair(&mut channel, "Phone", Kind::Phone, |shown, _| {
        numbers.send(shown.to_string()).unwrap();
        true
    })
    .ok();
    let (one, other) = (seen.recv().unwrap(), seen.recv().unwrap());
    attacker.join().unwrap();
    asked.join().unwrap().ok();
    assert_ne!(one, other, "the person has to be able to tell");
}

fn sent(files: &[PathBuf], from: &Side, to: &Side, knows: bool, go_on: bool) -> (Result<(), Error>, Result<Received, Error>) {
    let listener = listen(0).unwrap();
    let at = here(&listener);
    let paired = Paired(if knows { vec![device(from, "Phone")] } else { vec![] });
    thread::scope(|scope| {
        let got = scope.spawn(|| receive(listener.accept().unwrap().0, &to.me, &paired, &to.folder.join("in"), |_, _, _, _| true));
        let sent = send(open(files), &to.me.key, at, &from.me, |_, _| go_on);
        (sent, got.join().unwrap())
    })
}

fn inside(side: &Side) -> Vec<String> {
    let mut names: Vec<_> =
        fs::read_dir(side.folder.join("in")).map(|all| all.map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect()).unwrap_or_default();
    names.sort();
    names
}

#[test]
fn files_arrive_whole_and_replace_nothing() {
    let (phone, desktop) = (side("whole-phone"), side("whole-desktop"));
    let large: Vec<u8> = (0..3_000_001u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let files = [("صورة.jpg", large.as_slice()), ("empty.txt", b""), ("notes.txt", b"new")].map(|(name, content)| {
        let path = phone.folder.join(name);
        fs::write(&path, content).unwrap();
        path
    });
    fs::create_dir_all(desktop.folder.join("in")).unwrap();
    fs::write(desktop.folder.join("in/notes.txt"), "old").unwrap();

    let (result, got) = sent(&files, &phone, &desktop, true, true);
    result.unwrap();
    let Received::Files { from, files } = got.unwrap() else { panic!("not files") };
    assert_eq!((from.name.as_str(), files.len()), ("Phone", 3));
    assert_eq!(inside(&desktop), ["empty.txt", "notes (2).txt", "notes.txt", "صورة.jpg"]);
    assert_eq!(fs::read(&files[0]).unwrap(), large);
    assert_eq!(fs::read(desktop.folder.join("in/notes.txt")).unwrap(), b"old");
    assert_eq!(fs::read(desktop.folder.join("in/notes (2).txt")).unwrap(), b"new");
}

#[test]
fn a_device_that_is_not_paired_sends_nothing() {
    let (phone, desktop) = (side("stranger-phone"), side("stranger-desktop"));
    let file = phone.folder.join("a.txt");
    fs::write(&file, "hello").unwrap();
    let (result, got) = sent(&[file], &phone, &desktop, false, true);
    assert!(matches!(result, Err(Error::Refused(_))), "{result:?}");
    assert!(got.is_err());
    assert!(inside(&desktop).is_empty());
}

#[test]
fn stopping_leaves_nothing_behind() {
    let (phone, desktop) = (side("stop-phone"), side("stop-desktop"));
    let file = phone.folder.join("a.bin");
    fs::write(&file, vec![7; 1_000_000]).unwrap();
    let (result, got) = sent(&[file], &phone, &desktop, true, false);
    assert!(matches!(result, Err(Error::Stopped)));
    assert!(got.is_err());
    assert!(inside(&desktop).is_empty(), "{:?}", inside(&desktop));
}

#[test]
fn nothing_goes_to_a_device_that_only_took_the_address() {
    let (phone, desktop, other) = (side("wrong-phone"), side("wrong-desktop"), Identity::new());
    let file = phone.folder.join("a.txt");
    fs::write(&file, "secret").unwrap();
    let listener = listen(0).unwrap();
    let at = here(&listener);
    let paired = Paired(vec![device(&phone, "Phone")]);
    let result = thread::scope(|scope| {
        scope.spawn(|| receive(listener.accept().unwrap().0, &desktop.me, &paired, &desktop.folder.join("in"), |_, _, _, _| true).is_err());
        send(open(&[file]), &other.key, at, &phone.me, |_, _| true)
    });
    assert!(matches!(result, Err(Error::WrongDevice)), "{result:?}");
}

#[test]
fn names_stay_in_the_folder() {
    for (sent, kept) in [
        ("../../.bashrc", "bashrc"),
        ("/etc/passwd", "passwd"),
        ("C:\\Windows\\a.dll", "a.dll"),
        ("..", "file"),
        ("", "file"),
        ("photo\u{202e}gpj.exe", "photogpj.exe"),
        ("line\nbreak.txt", "linebreak.txt"),
        ("a:b?.txt", "a_b_.txt"),
        ("رسالة.pdf", "رسالة.pdf"),
    ] {
        assert_eq!(safe_name(sent), kept, "{sent:?}");
    }
    let long = safe_name(&format!("{}.jpeg", "س".repeat(300)));
    assert!(long.len() <= 200 && long.ends_with(".jpeg"), "{long}");
}

#[test]
fn keys_and_paired_devices_are_kept() {
    let kept = side("kept");
    let path = kept.folder.join("me.key");
    let first = Identity::kept_at(&path).unwrap().key;
    assert_eq!(first, Identity::kept_at(&path).unwrap().key);
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions()) & 0o777, 0o600);
    fs::write(&path, "short").unwrap();
    assert!(Identity::kept_at(&path).is_err(), "damaged keys aren't silently replaced");

    let mut paired = Paired::default();
    paired.add(device(&kept, "Phone"));
    paired.add(device(&kept, "New name"));
    paired.keep_at(&kept.folder.join("paired.json")).unwrap();
    let again = Paired::kept_at(&kept.folder.join("paired.json")).unwrap();
    assert_eq!((again.0.len(), again.find(&kept.me.key).unwrap().name.as_str()), (1, "New name"));
}

#[test]
fn devices_find_each_other() {
    let (one, other) = (side("find-one"), side("find-other"));
    let (heard, hears) = mpsc::channel();
    let _one = Finder::new(device(&one, "One"), 1111, move |found| drop(heard.send(found))).unwrap();
    let _other = Finder::new(device(&other, "Other"), 2222, |_| {}).unwrap();
    let key = other.me.key;
    let found = std::iter::from_fn(|| hears.recv_timeout(std::time::Duration::from_secs(5)).ok()).find(|found| found.device.key == key);
    let found = found.expect("the other device is found");
    assert_eq!((found.device.name.as_str(), found.at.port()), ("Other", 2222));
}

/// A connection that carries only so much from the sender, then breaks.
fn breaks_after(bytes: usize, to: SocketAddr) -> SocketAddr {
    use std::io::{Read, Write};
    let listener = listen(0).unwrap();
    let at = here(&listener);
    thread::spawn(move || {
        let (mut from, _) = listener.accept().unwrap();
        let mut to = TcpStream::connect(to).unwrap();
        let (mut back_from, mut back_to) = (to.try_clone().unwrap(), from.try_clone().unwrap());
        thread::spawn(move || std::io::copy(&mut back_from, &mut back_to));
        let (mut buffer, mut left) = ([0; 4096], bytes);
        while left > 0 {
            let wanted = left.min(buffer.len());
            let Ok(got @ 1..) = from.read(&mut buffer[..wanted]) else { break };
            to.write_all(&buffer[..got]).unwrap();
            left -= got;
        }
        to.shutdown(std::net::Shutdown::Both).ok();
        from.shutdown(std::net::Shutdown::Both).ok();
    });
    at
}

/// Bytes that can't be compressed, the same every time.
fn noise(length: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 32) as u8
        })
        .collect()
}

/// How much is told as sent at once.
const STEP: u64 = 256 << 10;

/// Sends once more, and gives how much was there before the first byte went.
fn sent_again(file: &PathBuf, phone: &Side, desktop: &Side) -> (u64, Vec<PathBuf>) {
    let listener = listen(0).unwrap();
    let at = here(&listener);
    let paired = Paired(vec![device(phone, "Phone")]);
    thread::scope(|scope| {
        let got = scope.spawn(|| receive(listener.accept().unwrap().0, &desktop.me, &paired, &desktop.folder.join("in"), |_, _, _, _| true));
        let mut first = None;
        send(open(&[file.clone()]), &desktop.me.key, at, &phone.me, |sent, _| {
            first.get_or_insert(sent);
            true
        })
        .unwrap();
        let Received::Files { files, .. } = got.join().unwrap().unwrap() else { panic!("not files") };
        (first.map_or(u64::MAX, |first| first - STEP), files)
    })
}

fn broken_off(phone: &Side, desktop: &Side, content: &[u8]) -> PathBuf {
    let file = phone.folder.join("film.mp4");
    fs::write(&file, content).unwrap();
    let listener = listen(0).unwrap();
    let at = breaks_after(1_500_000, here(&listener));
    let paired = Paired(vec![device(phone, "Phone")]);
    thread::scope(|scope| {
        let got = scope.spawn(|| receive(listener.accept().unwrap().0, &desktop.me, &paired, &desktop.folder.join("in"), |_, _, _, _| true));
        assert!(send(open(&[file.clone()]), &desktop.me.key, at, &phone.me, |_, _| true).is_err());
        assert!(got.join().unwrap().is_err());
    });
    assert!(!desktop.folder.join("in/film.mp4").exists(), "half a file never looks like a whole one");
    file
}

#[test]
fn a_broken_connection_goes_on_where_it_stopped() {
    let (phone, desktop) = (side("resume-phone"), side("resume-desktop"));
    let content = noise(4_000_000, 7);
    let file = broken_off(&phone, &desktop, &content);
    let (first, files) = sent_again(&file, &phone, &desktop);
    assert!(first > 1_300_000 && first < 1_500_000, "went on from {first}");
    assert!(fs::read(&files[0]).unwrap() == content);
    assert_eq!(inside(&desktop), ["film.mp4"]);
}

#[test]
fn a_file_that_changed_in_between_starts_over() {
    let (phone, desktop) = (side("changed-phone"), side("changed-desktop"));
    let file = broken_off(&phone, &desktop, &noise(4_000_000, 7));
    let other = noise(4_000_000, 8);
    fs::write(&file, &other).unwrap();
    let (first, files) = sent_again(&file, &phone, &desktop);
    assert_eq!(first, 0, "all of it goes again");
    assert!(fs::read(&files[0]).unwrap() == other);
}

#[test]
fn a_file_that_is_there_already_is_not_sent_again() {
    let (phone, desktop) = (side("twice-phone"), side("twice-desktop"));
    let file = phone.folder.join("photo.jpg");
    fs::write(&file, noise(1_000_000, 3)).unwrap();
    sent_again(&file, &phone, &desktop);
    let (first, files) = sent_again(&file, &phone, &desktop);
    assert_eq!(first, u64::MAX, "nothing went");
    assert_eq!(files, [desktop.folder.join("in/photo.jpg")]);
    assert_eq!(inside(&desktop), ["photo.jpg"]);
    // Another picture of the same name and size is another picture.
    fs::write(&file, noise(1_000_000, 4)).unwrap();
    sent_again(&file, &phone, &desktop);
    assert_eq!(inside(&desktop), ["photo (2).jpg", "photo.jpg"]);
}

#[test]
fn text_and_photos_mixed_arrive_whole() {
    let (phone, desktop) = (side("mixed-phone"), side("mixed-desktop"));
    // Longer than a step at its end, too.
    let mut content = "The same words again and again. ".repeat(20_000).into_bytes();
    content.extend(noise(900_000, 5));
    content.extend("and words once more ".repeat(30_000).into_bytes());
    let file = phone.folder.join("mixed.bin");
    fs::write(&file, &content).unwrap();
    let (_, files) = sent_again(&file, &phone, &desktop);
    assert!(fs::read(&files[0]).unwrap() == content);
}

#[test]
fn copied_text_arrives() {
    let (phone, desktop) = (side("text-phone"), side("text-desktop"));
    let listener = listen(0).unwrap();
    let at = here(&listener);
    let paired = Paired(vec![device(&phone, "Phone")]);
    let long = "\"نسخ\"\n\u{1}".repeat(40_000);
    thread::scope(|scope| {
        let got = scope.spawn(|| receive(listener.accept().unwrap().0, &desktop.me, &paired, &desktop.folder, |_, _, _, _| true));
        send_text(&long, &desktop.me.key, at, &phone.me).unwrap();
        let Received::Text { text, .. } = got.join().unwrap().unwrap() else { panic!("not text") };
        assert!(text == long);
    });
}

/// Files that refer to each other, empty ones, and ones that don't compress, all in one go.
#[test]
fn many_small_files_arrive_whole() {
    let (phone, desktop) = (side("many-phone"), side("many-desktop"));
    let files: Vec<_> = (0..300usize)
        .map(|at| {
            let path = phone.folder.join(format!("{at:03}.txt"));
            let content = match at % 4 {
                0 => format!("file {at}: ").repeat(at * 7).into_bytes(),
                1 => noise(at * 40, at as u64 + 1),
                2 => Vec::new(),
                _ => vec![at as u8; at],
            };
            fs::write(&path, content).unwrap();
            path
        })
        .collect();
    let (result, got) = sent(&files, &phone, &desktop, true, true);
    result.unwrap();
    let Received::Files { files: got, .. } = got.unwrap() else { panic!("not files") };
    assert_eq!(got.len(), files.len());
    for (sent, got) in files.iter().zip(&got) {
        assert!(fs::read(sent).unwrap() == fs::read(got).unwrap(), "{sent:?}");
    }
}
