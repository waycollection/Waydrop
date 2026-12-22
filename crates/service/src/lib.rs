//! Waydrop behind its screens. A [`Service`] does everything on threads of its own and says what
//! happens as [`Event`]s, which the phone's and the computer's app both show in their own way.

mod names;
mod turn;

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use std::{
    collections::{HashMap, HashSet},
    io,
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
pub use names::{What, label, size};
pub use turn::{Turn, Way};
pub use waydrop_link::{Device, Key, Kind, Source};
use waydrop_link::{Channel, Error, Finder, Found, Identity, Offer, Paired, Received};

/// One thing being sent or received.
pub type Id = u64;

#[derive(Debug)]
pub enum Event {
    /// A device is there, or still is. Not said again for every sign of life.
    Nearby(Device),
    /// Both screens show this number now. Goes to [`Question::answer`].
    Pairing(Question),
    Paired(Device),
    /// It didn't work out, with what to tell the person. None if it was declined here.
    NotPaired(Option<String>),
    /// `names` are the files that are coming, and empty for what's sent.
    Progress { id: Id, other: Device, incoming: bool, names: Vec<String>, done: u64, total: u64 },
    Sent { id: Id, to: Device },
    Received { id: Id, from: Device, files: Vec<PathBuf> },
    Text { from: Device, text: String },
    /// It stopped before the end. None if that was wished here.
    Failed { id: Id, why: Option<String> },
}

/// Whether the other screen shows the same number. Unanswered, it's a no.
#[derive(Debug)]
pub struct Question {
    pub name: String,
    pub number: String,
    answer: mpsc::Sender<bool>,
}

impl Question {
    pub fn answer(self, accept: bool) {
        self.answer.send(accept).ok();
    }
}

struct Inner {
    me: Identity,
    device: Device,
    folder: PathBuf,
    paired_path: PathBuf,
    paired: Mutex<Paired>,
    near: Mutex<HashMap<Key, SocketAddr>>,
    events: UnboundedSender<Event>,
    next: AtomicU64,
    stopped: Mutex<HashSet<Id>>,
    is_pairing: AtomicBool,
}

#[derive(Clone)]
pub struct Service {
    inner: Arc<Inner>,
    finder: Arc<Finder>,
}

impl Service {
    /// Starts listening. `keys` is a folder for this device's own files, `folder` where what's
    /// received goes.
    pub fn start(name: &str, kind: Kind, keys: &Path, folder: &Path) -> io::Result<(Self, UnboundedReceiver<Event>)> {
        let me = Identity::kept_at(&keys.join("me.key"))?;
        let paired_path = keys.join("paired.json");
        let (events, happens) = unbounded();
        let inner = Arc::new(Inner {
            device: Device { key: me.key, name: name.into(), kind },
            me,
            folder: folder.into(),
            paired: Mutex::new(Paired::kept_at(&paired_path)?),
            paired_path,
            near: Mutex::default(),
            events,
            next: AtomicU64::new(1),
            stopped: Mutex::default(),
            is_pairing: AtomicBool::new(false),
        });
        let listener = waydrop_link::listen(0)?;
        let port = listener.local_addr()?.port();
        let hears = inner.clone();
        let finder = Finder::new(inner.device.clone(), port, move |found| hears.found(found))?;
        let answers = inner.clone();
        thread("waydrop listener", move || {
            for stream in listener.incoming().flatten() {
                let inner = answers.clone();
                thread("waydrop receiver", move || inner.receive(stream));
            }
        });
        Ok((Service { inner, finder: Arc::new(finder) }, happens))
    }

    pub fn device(&self) -> &Device {
        &self.inner.device
    }

    pub fn paired(&self) -> Vec<Device> {
        self.inner.paired.lock().unwrap().0.clone()
    }

    pub fn is_near(&self, key: &Key) -> bool {
        self.inner.near.lock().unwrap().contains_key(key)
    }

    /// Looks for devices again. Every few seconds while a screen shows them is right.
    pub fn look(&self) {
        self.finder.ask().ok();
    }

    /// Asks a device that's near to pair.
    pub fn pair(&self, key: Key) {
        let inner = self.inner.clone();
        thread("waydrop pairing", move || {
            let result = inner.pairing(|inner| {
                let at = inner.address(&key)?;
                let stream = TcpStream::connect_timeout(&at, Duration::from_secs(5))?;
                // The person there reads the number and presses a button.
                stream.set_read_timeout(Some(Duration::from_secs(120)))?;
                let mut channel = Channel::open(stream, &inner.me)?;
                if channel.peer != key {
                    return Err(Error::WrongDevice);
                }
                waydrop_link::pair(&mut channel, &inner.device.name, inner.device.kind, |number, name| inner.ask(number, name))
            });
            inner.paired(result);
        });
    }

    pub fn forget(&self, key: &Key) -> io::Result<()> {
        let mut paired = self.inner.paired.lock().unwrap();
        paired.forget(key);
        paired.keep_at(&self.inner.paired_path)
    }

    /// Sends files. What becomes of it comes as events with the same id.
    pub fn send(&self, files: Vec<Source>, to: Device) -> Id {
        self.sending(to, move |inner, id, to, at| {
            let mut told = Told::default();
            waydrop_link::send(files, &to.key, at, &inner.me, |done, total| inner.progress(id, to, None, done, total, &mut told))
        })
    }

    pub fn send_text(&self, text: String, to: Device) -> Id {
        self.sending(to, move |inner, _, to, at| waydrop_link::send_text(&text, &to.key, at, &inner.me))
    }

    fn sending(&self, to: Device, send: impl FnOnce(&Inner, Id, &Device, SocketAddr) -> Result<(), Error> + Send + 'static) -> Id {
        let (inner, finder) = (self.inner.clone(), self.finder.clone());
        let id = inner.next.fetch_add(1, Ordering::Relaxed);
        thread("waydrop sender", move || {
            // It may have just woken up, or not been looked for yet.
            for _ in 0..10 {
                if inner.near.lock().unwrap().contains_key(&to.key) {
                    break;
                }
                finder.ask().ok();
                std::thread::sleep(Duration::from_millis(200));
            }
            let result = inner.address(&to.key).and_then(|at| send(&inner, id, &to, at));
            if let Err(Error::Io(_)) = &result {
                // It isn't where it was: it has to be found again.
                inner.near.lock().unwrap().remove(&to.key);
            }
            inner.stopped.lock().unwrap().remove(&id);
            inner.tell(match result {
                Ok(()) => Event::Sent { id, to },
                Err(error) => Event::Failed { id, why: told(error) },
            });
        });
        id
    }

    /// Stops sending or receiving.
    pub fn stop(&self, id: Id) {
        self.inner.stopped.lock().unwrap().insert(id);
    }
}

/// When the screen last heard how far something is.
#[derive(Default)]
struct Told(Option<Instant>);

impl Inner {
    fn tell(&self, event: Event) {
        self.events.unbounded_send(event).ok();
    }

    fn address(&self, key: &Key) -> Result<SocketAddr, Error> {
        self.near.lock().unwrap().get(key).copied().ok_or_else(|| Error::Refused("It can't be found. Is Waydrop open there, on the same Wi-Fi?".into()))
    }

    fn found(&self, found: Found) {
        let is_new = self.near.lock().unwrap().insert(found.device.key, found.at).is_none();
        if is_new {
            self.tell(Event::Nearby(found.device));
        }
    }

    fn ask(&self, number: &str, name: &str) -> bool {
        let (answer, answered) = mpsc::channel();
        self.tell(Event::Pairing(Question { name: name.into(), number: number.into(), answer }));
        answered.recv_timeout(Duration::from_secs(110)).unwrap_or(false)
    }

    /// One at a time: a second question would push the first off the screen.
    fn pairing(&self, pair: impl FnOnce(&Self) -> Result<Device, Error>) -> Result<Device, Error> {
        if self.is_pairing.swap(true, Ordering::AcqRel) {
            return Err(Error::Refused("Another device is just being connected.".into()));
        }
        let result = pair(self);
        self.is_pairing.store(false, Ordering::Release);
        result
    }

    fn paired(&self, result: Result<Device, Error>) {
        let result = result.and_then(|device| {
            let mut paired = self.paired.lock().unwrap();
            paired.add(device.clone());
            paired.keep_at(&self.paired_path)?;
            Ok(device)
        });
        self.tell(match result {
            Ok(device) => Event::Paired(device),
            Err(error) => Event::NotPaired(told(error)),
        });
    }

    fn receive(&self, stream: TcpStream) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let paired = self.paired.lock().unwrap().clone();
        let (mut last, mut has_begun) = (Told::default(), false);
        let result = waydrop_link::receive(stream, &self.me, &paired, &self.folder, |from, offers, done, total| {
            has_begun = true;
            self.progress(id, from, Some(offers), done, total, &mut last)
        });
        self.stopped.lock().unwrap().remove(&id);
        match result {
            Ok(Received::Files { from, files }) => self.tell(Event::Received { id, from, files }),
            Ok(Received::Text { from, text }) => self.tell(Event::Text { from, text }),
            Ok(Received::Pairing(mut channel, asked)) => {
                // Not told when it's busy: the person here didn't ask for anything.
                if self.is_pairing.load(Ordering::Acquire) {
                    return;
                }
                let result = self.pairing(|inner| {
                    waydrop_link::accept_pairing(&mut channel, asked, &inner.device.name, inner.device.kind, |number, name| inner.ask(number, name))
                });
                self.paired(result);
            }
            Err(error) if has_begun => self.tell(Event::Failed { id, why: told(error) }),
            // Someone knocked, and nothing came of it.
            Err(error) => log::info!("nothing received: {error}"),
        }
    }

    /// Tells how far it is, not more often than a screen can show, and whether to go on.
    fn progress(&self, id: Id, other: &Device, incoming: Option<&[Offer]>, done: u64, total: u64, told: &mut Told) -> bool {
        if told.0.is_none_or(|last| last.elapsed() > Duration::from_millis(40)) {
            told.0 = Some(Instant::now());
            let names = incoming.unwrap_or_default().iter().map(|offer| waydrop_link::safe_name(&offer.name)).collect();
            self.tell(Event::Progress { id, other: other.clone(), incoming: incoming.is_some(), names, done, total });
        }
        !self.stopped.lock().unwrap().contains(&id)
    }
}

/// An error as the person should read it. None where they stopped it themselves.
fn told(error: Error) -> Option<String> {
    match error {
        Error::Stopped => None,
        error => {
            let text = error.to_string();
            let mut letters = text.chars();
            letters.next().map(|first| first.to_uppercase().chain(letters).collect())
        }
    }
}

fn thread(name: &str, run: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new().name(name.into()).spawn(run) {
        log::error!("{name} can't start: {error}");
    }
}
