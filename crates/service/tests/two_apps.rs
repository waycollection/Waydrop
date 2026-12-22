use futures_channel::mpsc::UnboundedReceiver;
use std::{fs, path::PathBuf, time::{Duration, Instant}};
use waydrop_service::*;

struct App {
    service: Service,
    events: UnboundedReceiver<Event>,
    folder: PathBuf,
}

impl App {
    fn start(name: &str, kind: Kind) -> Self {
        let folder = std::env::temp_dir().join(format!("waydrop-apps-{}-{name}", std::process::id()));
        let (service, events) = Service::start(name, kind, &folder.join("keys"), &folder.join("in")).unwrap();
        App { service, events, folder }
    }

    /// The first event that `wanted` makes something of.
    fn wait<T>(&mut self, mut wanted: impl FnMut(Event) -> Option<T>) -> T {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            match self.events.try_recv() {
                Ok(event) => {
                    if let Some(found) = wanted(event) {
                        return found;
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        panic!("{} waited in vain", self.service.device().name)
    }
}

impl Drop for App {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.folder).ok();
    }
}

/// The whole way: find, pair, send, stop, text. In one test, as they share the network.
#[test]
fn two_apps_together() {
    let (mut phone, mut desktop) = (App::start("Test phone", Kind::Phone), App::start("Test desktop", Kind::Desktop));
    let key = desktop.service.device().key;
    phone.wait(|event| matches!(event, Event::Nearby(device) if device.key == key).then_some(()));

    // Declined there: neither trusts the other.
    phone.service.pair(key);
    phone.wait(|event| if let Event::Pairing(question) = event { Some(question.answer(true)) } else { None });
    desktop.wait(|event| if let Event::Pairing(question) = event { Some(question.answer(false)) } else { None });
    let why = phone.wait(|event| if let Event::NotPaired(why) = event { Some(why) } else { None });
    assert_eq!(why.as_deref(), Some("Test desktop didn't accept"));
    assert!(phone.service.paired().is_empty() && desktop.service.paired().is_empty());

    phone.service.pair(key);
    let (one, other) = (
        phone.wait(|event| if let Event::Pairing(question) = event { Some(question) } else { None }),
        desktop.wait(|event| if let Event::Pairing(question) = event { Some(question) } else { None }),
    );
    assert_eq!((one.name.as_str(), other.name.as_str(), &one.number), ("Test desktop", "Test phone", &other.number));
    one.answer(true);
    other.answer(true);
    let to = phone.wait(|event| if let Event::Paired(device) = event { Some(device) } else { None });
    desktop.wait(|event| matches!(event, Event::Paired(_)).then_some(()));

    let file = phone.folder.join("photo.jpg");
    fs::write(&file, vec![9; 5_000_000]).unwrap();
    let id = phone.service.send(vec![Source::open(&file).unwrap()], to.clone());
    let files = desktop.wait(|event| if let Event::Received { files, .. } = event { Some(files) } else { None });
    assert_eq!(files, [desktop.folder.join("in/photo.jpg")]);
    phone.wait(|event| matches!(event, Event::Sent { id: sent, .. } if sent == id).then_some(()));

    phone.service.send_text("مرحبا".into(), to);
    let text = desktop.wait(|event| if let Event::Text { text, .. } = event { Some(text) } else { None });
    assert_eq!(text, "مرحبا");

    // Forgotten there, nothing more is taken.
    desktop.service.forget(&phone.service.device().key).unwrap();
    let id = phone.service.send(vec![Source::open(&file).unwrap()], phone.service.paired()[0].clone());
    let why = phone.wait(|event| if let Event::Failed { id: failed, why } = event { (failed == id).then_some(why) } else { None });
    assert_eq!(why.as_deref(), Some("These devices aren't paired"));
}
