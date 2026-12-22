//! Waydrop on the command line, to try the link between two real devices.
//!
//!     try <folder for keys> receive <folder>     waits, for pairing and for files
//!     try <folder for keys> pair [name]          with the first device found, or the one of that name
//!     try <folder for keys> send <file>...       to the first paired device found
//!
//! Pairing asks here on both sides. `WAYDROP_ACCEPT=1` accepts by itself: only for tests, where
//! someone compares the printed numbers afterwards.

use std::{io::Write, path::PathBuf, sync::mpsc, time::Duration, time::Instant};
use waydrop_link::*;

fn is_same(number: &str, other: &str) -> bool {
    print!("{other} should show {number}. Accept? [y/N] ");
    std::io::stdout().flush().ok();
    if std::env::var_os("WAYDROP_ACCEPT").is_some() {
        println!("(by itself)");
        return true;
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).is_ok() && line.trim().eq_ignore_ascii_case("y")
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(keys), Some(what)) = (args.next(), args.next()) else { return Err("try <keys> receive|pair|send".into()) };
    let me = Identity::kept_at(&keys.join("me.key"))?;
    let mut paired = Paired::kept_at(&keys.join("paired.json"))?;
    let (name, kind) = if cfg!(target_os = "android") { ("Phone", Kind::Phone) } else { ("Pretend phone", Kind::Phone) };
    let listener = listen(0)?;
    let (heard, hears) = mpsc::channel();
    let device = Device { key: me.key, name: name.into(), kind };
    let start = Instant::now();
    let finder = Finder::new(device, listener.local_addr()?.port(), move |found| drop(heard.send(found)))?;
    let find = |wanted: &dyn Fn(&Found) -> bool| {
        for _ in 0..10 {
            finder.ask().ok();
            let until = Instant::now() + Duration::from_secs(1);
            while let Ok(found) = hears.recv_timeout(until.saturating_duration_since(Instant::now())) {
                if wanted(&found) {
                    println!("found {} at {} after {:?}", found.device.name, found.at, start.elapsed());
                    return Ok(found);
                }
            }
        }
        Err("no device found")
    };
    match what.to_str() {
        Some("receive") => {
            let folder = args.next().ok_or("receive into which folder?")?;
            println!("waiting as {name}");
            for stream in listener.incoming() {
                let start = Instant::now();
                match receive(stream?, &me, &paired, &folder, |_, _, _, _| true) {
                    Ok(Received::Files { from, files }) => {
                        let size: u64 = files.iter().filter_map(|file| file.metadata().ok()).map(|about| about.len()).sum();
                        println!("{} files from {}, {:.1} MB/s", files.len(), from.name, size as f64 / 1e6 / start.elapsed().as_secs_f64());
                    }
                    Ok(Received::Text { from, text }) => println!("text from {}: {text}", from.name),
                    Ok(Received::Pairing(mut channel, asked)) => match accept_pairing(&mut channel, asked, name, kind, is_same) {
                        Ok(device) => {
                            println!("paired with {}", device.name);
                            paired.add(device);
                            paired.keep_at(&keys.join("paired.json"))?;
                        }
                        Err(error) => println!("not paired: {error}"),
                    },
                    Err(error) => println!("nothing taken: {error}"),
                }
            }
        }
        Some("pair") => {
            let wanted = args.next().map(|name| name.to_string_lossy().into_owned());
            let found = find(&|found| wanted.as_ref().is_none_or(|name| *name == found.device.name))?;
            let mut channel = Channel::open(std::net::TcpStream::connect(found.at)?, &me)?;
            let device = pair(&mut channel, name, kind, is_same)?;
            println!("paired with {}", device.name);
            paired.add(device);
            paired.keep_at(&keys.join("paired.json"))?;
        }
        Some("send") => {
            let files: Vec<_> = args.collect();
            let found = find(&|found| paired.find(&found.device.key).is_some())?;
            let start = Instant::now();
            let mut all = 0;
            let files = files.iter().map(|path| Source::open(path)).collect::<Result<_, _>>()?;
            send(files, &found.device.key, found.at, &me, |_, total| {
                all = total;
                true
            })?;
            println!("sent {:.1} MB at {:.1} MB/s", all as f64 / 1e6, all as f64 / 1e6 / start.elapsed().as_secs_f64());
        }
        Some("text") => {
            let found = find(&|found| paired.find(&found.device.key).is_some())?;
            send_text(&args.next().ok_or("which text?")?.to_string_lossy(), &found.device.key, found.at, &me)?;
            println!("sent");
        }
        _ => return Err("receive, pair, send or text".into()),
    }
    Ok(())
}
