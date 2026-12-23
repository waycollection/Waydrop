//! Waydrop: sends files between your phone and your computer, over your own Wi-Fi.

mod fonts;
mod icons;
mod system;
mod window;

use std::fs::{self, File};
use waydrop_service::Service;
use waykit::{App, Bounds, Theme, WindowBounds, WindowOptions, application, prelude::*, px, size};

fn main() {
    let keys = system::keys();
    // Two at once would both be this computer, and take each other's files.
    let lock = fs::create_dir_all(&keys).and_then(|()| File::create(keys.join("lock")));
    if let Ok(lock) = &lock
        && let Err(fs::TryLockError::WouldBlock) = lock.try_lock()
    {
        eprintln!("Waydrop is open already.");
        return;
    }
    let (service, events) = match Service::start(&system::name(), system::kind(), &keys, &system::downloads()) {
        Ok(started) => started,
        Err(error) => {
            eprintln!("Waydrop can't start: {error}");
            std::process::exit(1);
        }
    };
    application().run(move |cx: &mut App| {
        Theme::follow_settings(Theme::black(), cx);
        cx.text_system().set_default_family(Some(fonts::TEXT.into()));
        let bounds = Bounds::centered(None, size(px(960.), px(620.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(480.))),
                app_id: Some("waydrop".into()),
                ..Default::default()
            },
            |window, cx| {
                window.set_window_title("Waydrop");
                cx.new(|cx| window::Waydrop::new(service, events, window, cx))
            },
        )
        .expect("a window could not be opened");
    });
    drop(lock);
}
