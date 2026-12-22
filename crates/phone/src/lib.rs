//! Waydrop on Android: one screen for sending and what came, one for connecting a computer.
#![cfg(target_os = "android")]

mod android;
mod icons;
mod turn;

use android::{Given, Phone};
use futures::StreamExt;
use gpui::{ClipboardItem, SharedString, svg};
use std::{path::PathBuf, rc::Rc, time::Duration};
use turn::{Turn, Way};
use waydrop_service::{Device, Event, Id, Key, Kind, Question, Service, Source};
use waykit::{ActiveTheme as _, App, ClickEvent, Context, Div, FontWeight, IntoElement, Render, Rgba, Stateful, Theme, Window, WindowOptions, div, prelude::*, px, relative};
use waykit_android::{AndroidApp, AndroidPlatform, keep_awake};

/// Something to send, before it's known to whom.
enum Parcel {
    Files(Vec<Source>),
    Text(String),
}

impl Parcel {
    fn label(&self) -> (SharedString, What) {
        match self {
            Parcel::Files(files) => label(&files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>()),
            Parcel::Text(_) => ("Copied text".into(), What::Text),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum What {
    Photo,
    Video,
    File,
    Text,
}

impl What {
    fn of(name: &str) -> Self {
        let ending = name.rsplit_once('.').map(|(_, ending)| ending.to_ascii_lowercase()).unwrap_or_default();
        match ending.as_str() {
            "jpg" | "jpeg" | "png" | "webp" | "gif" | "heic" | "heif" | "avif" | "jxl" | "bmp" | "dng" => What::Photo,
            "mp4" | "mkv" | "webm" | "mov" | "avi" | "3gp" | "m4v" => What::Video,
            _ => What::File,
        }
    }

    fn icon(self) -> &'static [u8] {
        match self {
            What::Photo => icons::PHOTO,
            What::Video => icons::VIDEO,
            What::File => icons::FILE,
            What::Text => icons::CLIPBOARD,
        }
    }
}

/// "Beach.mp4", "3 photos", "5 files".
fn label(names: &[&str]) -> (SharedString, What) {
    let what = names.first().map_or(What::File, |name| What::of(name));
    let is_same = names.iter().all(|name| What::of(name) == what);
    match names {
        [name] => (SharedString::from(name.to_string()), what),
        many => {
            let kind = match what {
                What::Photo if is_same => "photos",
                What::Video if is_same => "videos",
                _ => "files",
            };
            (format!("{} {kind}", many.len()).into(), if is_same { what } else { What::File })
        }
    }
}

/// Something on its way.
struct Moving {
    id: Id,
    name: SharedString,
    what: What,
    other: Device,
    incoming: bool,
    done: u64,
    total: u64,
}

/// Something that went or came, newest first.
struct Past {
    name: SharedString,
    what: What,
    about: SharedString,
    then: Then,
}

enum Then {
    Nothing,
    Open(PathBuf),
    Copy(String),
}

/// What's on the screen, with what it shows: a page that's leaving still has to be drawn when what
/// it was about is gone.
#[derive(Clone, PartialEq)]
enum Page {
    Home,
    Connect,
    Waiting(SharedString),
    Number { name: SharedString, number: SharedString },
    Choose(SharedString),
}

impl Page {
    fn depth(&self) -> u8 {
        match self {
            Page::Home => 0,
            Page::Connect => 1,
            Page::Waiting(_) => 2,
            Page::Number { .. } => 3,
            Page::Choose(_) => 4,
        }
    }
}

struct Waydrop {
    page: Page,
    turn: Option<Turn<Page>>,
    /// The person asked Android for no animations.
    is_still: bool,
    phone: Phone,
    service: Service,
    paired: Vec<Device>,
    /// Devices that are there, paired or not.
    near: Vec<Device>,
    /// Which paired device things go to.
    target: Option<Key>,
    moving: Vec<Moving>,
    past: Vec<Past>,
    /// The number on both screens.
    question: Option<Question>,
    /// Asked to pair, or accepted here: the other side has yet to answer.
    waits_for: Option<SharedString>,
    connecting: bool,
    /// From another app: to whom?
    parcel: Option<Parcel>,
    message: Option<SharedString>,
    messages: usize,
}

impl Waydrop {
    fn new(phone: Phone, service: Service, mut events: futures::channel::mpsc::UnboundedReceiver<Event>, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update(cx, |this, cx| this.happened(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        if let Some(mut given) = android::given() {
            cx.spawn(async move |this, cx| {
                while let Some(given) = given.next().await {
                    if this.update(cx, |this, cx| this.given(given, cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.spawn(async move |this, cx| {
            while this.update(cx, |this, _| this.service.look()).is_ok() {
                cx.background_executor().timer(Duration::from_secs(4)).await;
            }
        })
        .detach();
        let paired = service.paired();
        Self {
            page: if paired.is_empty() { Page::Connect } else { Page::Home },
            turn: None,
            is_still: phone.is_still(),
            target: paired.last().map(|device| device.key),
            phone,
            service,
            paired,
            near: Vec::new(),
            moving: Vec::new(),
            past: Vec::new(),
            question: None,
            waits_for: None,
            connecting: false,
            parcel: None,
            message: None,
            messages: 0,
        }
    }

    fn target(&self) -> Option<&Device> {
        self.paired.iter().find(|device| Some(device.key) == self.target).or(self.paired.last())
    }

    fn say(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.message = Some(message.into());
        self.messages += 1;
        let this_one = self.messages;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            this.update(cx, |this, cx| {
                if this.messages == this_one {
                    this.message = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn remember(&mut self, name: SharedString, what: What, about: String, then: Then) {
        self.past.insert(0, Past { name, what, about: about.into(), then });
        self.past.truncate(50);
    }

    fn happened(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Nearby(device) => {
                self.near.retain(|known| known.key != device.key);
                self.near.push(device);
            }
            Event::Pairing(question) => {
                self.waits_for = None;
                self.question = Some(question);
            }
            Event::Paired(device) => {
                self.target = Some(device.key);
                self.paired = self.service.paired();
                (self.question, self.waits_for, self.connecting) = (None, None, false);
                self.say(format!("Connected to {}", device.name), cx);
            }
            Event::NotPaired(why) => {
                (self.question, self.waits_for) = (None, None);
                if let Some(why) = why {
                    self.say(why, cx);
                }
            }
            Event::Progress { id, other, incoming, done, total } => match self.moving.iter_mut().find(|moving| moving.id == id) {
                Some(moving) => (moving.done, moving.total) = (done, total),
                None => self.moving.push(Moving { id, name: "Files".into(), what: What::File, other, incoming, done, total }),
            },
            Event::Sent { id, to } => {
                if let Some(moving) = self.ended(id) {
                    self.remember(moving.name, moving.what, format!("To {}", to.name), Then::Nothing);
                }
            }
            Event::Received { id, from, files } => {
                self.ended(id);
                self.phone.arrived(&files);
                let names: Vec<_> = files.iter().map(|file| file.file_name().unwrap_or_default().to_string_lossy()).collect();
                let (name, what) = label(&names.iter().map(|name| name.as_ref()).collect::<Vec<_>>());
                let then = files.into_iter().next().map_or(Then::Nothing, Then::Open);
                self.remember(name, what, format!("From {}, in Downloads", from.name), then);
            }
            Event::Text { from, text } => {
                self.remember("Copied text".into(), What::Text, format!("From {}", from.name), Then::Copy(text));
            }
            Event::Failed { id, why } => {
                let moving = self.ended(id);
                if let Some(why) = why {
                    self.say(why, cx);
                } else if moving.is_some_and(|moving| moving.incoming) {
                    self.say("Stopped", cx);
                }
            }
        }
        // As long as something is on its way, the phone shouldn't fall asleep over it.
        keep_awake(!self.moving.is_empty());
        cx.notify();
    }

    fn ended(&mut self, id: Id) -> Option<Moving> {
        let at = self.moving.iter().position(|moving| moving.id == id)?;
        Some(self.moving.remove(at))
    }

    fn given(&mut self, given: Given, cx: &mut Context<Self>) {
        match given {
            Given::Files { files, shared: true } => self.parcel = Some(Parcel::Files(files)),
            Given::Files { files, shared: false } => {
                if let Some(to) = self.target().cloned() {
                    self.send(Parcel::Files(files), to);
                }
            }
            Given::Text(text) => self.parcel = Some(Parcel::Text(text)),
            Given::CouldNot(what) => self.say(what, cx),
            Given::Back => self.back(cx),
        }
        cx.notify();
    }

    fn send(&mut self, parcel: Parcel, to: Device) {
        let (name, what) = parcel.label();
        let id = match parcel {
            Parcel::Files(files) => self.service.send(files, to.clone()),
            Parcel::Text(text) => self.service.send_text(text, to.clone()),
        };
        self.moving.push(Moving { id, name, what, other: to, incoming: false, done: 0, total: 0 });
    }

    fn send_clipboard(&mut self, cx: &mut Context<Self>) {
        let copied = cx.read_from_clipboard().and_then(|item| item.text()).filter(|text| !text.is_empty());
        match (copied, self.target().cloned()) {
            (Some(text), Some(to)) => self.send(Parcel::Text(text), to),
            _ => self.say("Nothing is copied", cx),
        }
        cx.notify();
    }

    /// The page that what's going on asks for.
    fn wanted(&self) -> Page {
        if let Some(question) = &self.question {
            return Page::Number { name: question.name.clone().into(), number: question.number.clone().into() };
        }
        if let Some(name) = &self.waits_for {
            return Page::Waiting(name.clone());
        }
        match &self.parcel {
            _ if self.paired.is_empty() || self.connecting => Page::Connect,
            Some(parcel) => Page::Choose(parcel.label().0),
            None => Page::Home,
        }
    }

    /// Starts going to the page that's wanted now, if that's another.
    fn turn(&mut self) {
        if self.turn.as_ref().is_some_and(|turn| turn.done() == 1.) {
            self.turn = None;
        }
        let wanted = self.wanted();
        if wanted == self.page {
            return;
        }
        let from = std::mem::replace(&mut self.page, wanted);
        if self.is_still {
            return;
        }
        let way = if self.page.depth() > from.depth() { Way::In } else { Way::Out };
        // Turned around halfway, it goes back from where it is.
        let start = self.turn.take().filter(|turn| turn.from == self.page).map_or(0., |turn| 1. - turn.done());
        self.turn = Some(Turn::new(from, way, start));
    }

    /// Android's own way back: a swipe from the edge, or its button.
    fn back(&mut self, cx: &mut Context<Self>) {
        if self.question.is_some() {
            self.answer(false, cx);
        } else if self.parcel.take().is_none() {
            if self.connecting && !self.paired.is_empty() {
                self.connecting = false;
            } else {
                self.phone.leave();
            }
        }
        cx.notify();
    }

    fn answer(&mut self, accept: bool, cx: &mut Context<Self>) {
        if let Some(question) = self.question.take() {
            if accept {
                self.waits_for = Some(question.name.clone().into());
            }
            question.answer(accept);
        }
        cx.notify();
    }
}

// The screens.

/// How a device's row stands out from what it's on.
enum Look {
    Prominent,
    OnPage,
    OnSheet,
}

fn icon(data: &'static [u8], size: f32, color: Rgba) -> impl IntoElement {
    svg().data(data).size(px(size)).text_color(color)
}

fn kind_icon(kind: Kind) -> &'static [u8] {
    match kind {
        Kind::Phone => icons::PHONE,
        Kind::Laptop => icons::LAPTOP,
        Kind::Desktop => icons::DESKTOP,
    }
}

fn tile(data: &'static [u8], size: f32, background: Rgba, color: Rgba) -> Div {
    div().flex_none().size(px(size)).rounded(px(size * 0.28)).rounded_smoothing(1.).bg(background).flex().items_center().justify_center().child(icon(data, (size * 0.52).round(), color))
}

fn title(text: &'static str) -> Div {
    div().text_size(px(32.)).line_height(px(40.)).font_weight(FontWeight::BOLD).child(text)
}

/// A button as wide as there's room for.
fn wide(id: &'static str, text: &'static str, prominent: bool, theme: &Theme, press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Stateful<Div> {
    let (background, pressed, color) = if prominent { (theme.accent, theme.accent_active, theme.on_accent) } else { (theme.control, theme.control_active, theme.label) };
    div().id(id).h(px(54.)).rounded(px(27.)).flex().items_center().justify_center().bg(background).active_style(move |style| style.bg(pressed)).text_color(color).font_weight(FontWeight::SEMIBOLD).child(text).on_click(press)
}

impl Waydrop {
    fn device_row(&self, at: usize, device: &Device, about: &'static str, look: Look, theme: &Theme, press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Stateful<Div> {
        let (background, pressed, color, second, behind) = match look {
            Look::Prominent => (theme.accent, theme.accent_active, theme.on_accent, theme.on_accent, theme.accent_hover),
            Look::OnPage => (theme.raised, theme.control, theme.label, theme.secondary_label, theme.control_hover),
            Look::OnSheet => (theme.control, theme.control_active, theme.label, theme.secondary_label, theme.control_active),
        };
        div()
            .id(("device", at))
            .flex()
            .items_center()
            .gap(px(14.))
            .p(px(14.))
            .rounded(px(24.))
            .rounded_smoothing(1.)
            .bg(background)
            .active_style(move |style| style.bg(pressed))
            .text_color(color)
            .child(tile(kind_icon(device.kind), 48., behind, color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_size(px(18.)).line_height(px(24.)).font_weight(FontWeight::SEMIBOLD).truncate().child(device.name.clone()))
                    .child(div().text_size(px(15.)).line_height(px(20.)).text_color(second).child(about)),
            )
            .on_click(press)
    }

    /// Both screens show a number.
    fn number(&self, name: &SharedString, number: &SharedString, theme: &Theme, cx: &mut Context<Self>) -> Div {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().px(px(4.)).text_size(px(28.)).line_height(px(36.)).font_weight(FontWeight::BOLD).child(format!("Connect to {name}")))
            .child(div().px(px(4.)).pt(px(8.)).text_color(theme.secondary_label).child("You only do this once."))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.))
                    .child(div().text_size(px(62.)).line_height(px(72.)).font_weight(FontWeight::SEMIBOLD).child(number.clone()))
                    .child(div().max_w(px(280.)).text_center().text_color(theme.secondary_label).child(format!("Does {name} show the same number? Accept on both."))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(wide("accept", "Accept", true, theme, cx.listener(|this, _, _, cx| this.answer(true, cx))))
                    .child(wide("decline", "Decline", false, theme, cx.listener(|this, _, _, cx| this.answer(false, cx)))),
            )
    }

    fn waiting(&self, name: &SharedString, theme: &Theme) -> Div {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(div().text_size(px(22.)).line_height(px(28.)).font_weight(FontWeight::SEMIBOLD).child(format!("Waiting for {name}")))
            .child(div().text_color(theme.secondary_label).child("Accept there too."))
    }

    /// Devices to connect to.
    fn connect(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let others: Vec<_> = self.near.iter().filter(|device| !self.paired.iter().any(|paired| paired.key == device.key)).cloned().collect();
        let none = others.is_empty();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(title("Connect"))
            .child(div().px(px(4.)).pb(px(8.)).text_color(theme.secondary_label).child("Open Waydrop on your computer, on the same Wi-Fi."))
            .children(others.into_iter().enumerate().map(|(at, device)| {
                let (key, name) = (device.key, SharedString::from(device.name.clone()));
                self.device_row(at, &device, "Tap to connect", Look::OnPage, theme, cx.listener(move |this, _, _, cx| {
                    this.waits_for = Some(name.clone());
                    this.service.pair(key);
                    cx.notify();
                }))
            }))
            .when(none, |list| list.child(div().flex_1().flex().items_center().justify_center().text_color(theme.secondary_label).child("Looking for devices…")))
            .when(!none, |list| list.child(div().flex_1()))
            .when(!self.paired.is_empty(), |list| {
                list.child(wide("back", "Back", false, theme, cx.listener(|this, _, _, cx| {
                    this.connecting = false;
                    cx.notify();
                })))
            })
    }

    /// How tall the sheet is: known before it's drawn, as it starts below the screen.
    fn sheet_height(&self) -> f32 {
        22. + 34. + 12. + self.paired.len() as f32 * (76. + 12.) + 54. + 34.
    }

    /// Something from another app: to whom does it go? A sheet over the page.
    fn choose(&self, label: &SharedString, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("sheet")
            .absolute()
            .left_0()
            .right_0()
            .h(px(self.sheet_height()))
            .px(px(16.))
            .pt(px(22.))
            .rounded_t(px(36.))
            .rounded_smoothing(1.)
            .bg(theme.raised)
            .occlude()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().px(px(4.)).h(px(34.)).text_size(px(24.)).line_height(px(34.)).font_weight(FontWeight::BOLD).truncate().child(format!("Send {label} to")))
            .children(self.paired.iter().enumerate().map(|(at, device)| {
                let to = device.clone();
                let about = if self.service.is_near(&device.key) { "Ready, on the same Wi-Fi" } else { "Not found yet" };
                let look = if Some(device.key) == self.target().map(|target| target.key) { Look::Prominent } else { Look::OnSheet };
                self.device_row(at, device, about, look, theme, cx.listener(move |this, _, _, cx| {
                    if let Some(parcel) = this.parcel.take() {
                        this.target = Some(to.key);
                        this.send(parcel, to.clone());
                    }
                    cx.notify();
                }))
            }))
            .child(wide("cancel", "Cancel", false, theme, cx.listener(|this, _, _, cx| {
                this.parcel = None;
                cx.notify();
            })))
    }

    fn home(&self, target: &Device, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let is_near = self.service.is_near(&target.key);
        let send = |id: &'static str, data: &'static [u8], text: &'static str| {
            let pressed = theme.control;
            div().id(id).flex_1().h(px(100.)).p(px(14.)).rounded(px(24.)).rounded_smoothing(1.).bg(theme.raised).active_style(move |style| style.bg(pressed)).flex().flex_col().justify_between().font_weight(FontWeight::MEDIUM).text_size(px(16.)).child(icon(data, 28., theme.label)).child(text)
        };
        let pressed = theme.control;
        let key = target.key;
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div().flex().items_center().justify_between().px(px(4.)).child(title("Waydrop")).child(
                    div().id("add").size(px(44.)).rounded(px(22.)).bg(theme.control).active_style({
                        let pressed = theme.control_active;
                        move |style| style.bg(pressed)
                    }).flex().items_center().justify_center().child(icon(icons::PLUS, 22., theme.label)).on_click(cx.listener(|this, _, _, cx| {
                        this.connecting = true;
                        cx.notify();
                    })),
                ),
            )
            .child(
                div()
                    .id("target")
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .p(px(16.))
                    .rounded(px(26.))
                    .rounded_smoothing(1.)
                    .bg(theme.raised)
                    .child(tile(kind_icon(target.kind), 60., if is_near { theme.accent } else { theme.control_hover }, theme.on_accent))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_size(px(22.)).line_height(px(28.)).font_weight(FontWeight::SEMIBOLD).truncate().child(target.name.clone()))
                            .child(div().text_size(px(15.)).line_height(px(20.)).text_color(theme.secondary_label).child(if is_near { "Ready, on the same Wi-Fi" } else { "Looking for it…" })),
                    )
                    .when(self.paired.len() > 1, |card| {
                        card.active_style(move |style| style.bg(pressed)).child(icon(icons::NEXT, 22., theme.secondary_label)).on_click(cx.listener(move |this, _, _, cx| {
                            let at = this.paired.iter().position(|device| device.key == key).unwrap_or(0);
                            this.target = Some(this.paired[(at + 1) % this.paired.len()].key);
                            cx.notify();
                        }))
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(send("photos", icons::PHOTO, "Photos").on_click(cx.listener(|this, _, _, _| this.phone.pick_photos())))
                    .child(send("files", icons::FILE, "Files").on_click(cx.listener(|this, _, _, _| this.phone.pick_files())))
                    .child(send("clipboard", icons::CLIPBOARD, "Clipboard").on_click(cx.listener(|this, _, _, cx| this.send_clipboard(cx)))),
            )
            .child(div().px(px(4.)).pt(px(10.)).text_size(px(20.)).line_height(px(26.)).font_weight(FontWeight::SEMIBOLD).child("Recent"))
            .child(self.recent(theme, cx))
    }

    fn recent(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let line = || div().ml(px(66.)).h(px(1.)).bg(theme.separator);
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        for moving in &self.moving {
            if !rows.is_empty() {
                rows.push(line().into_any_element());
            }
            let part = if moving.total == 0 { 0. } else { moving.done as f32 / moving.total as f32 };
            let way = if moving.incoming { "from" } else { "to" };
            let about = if moving.total == 0 { format!("Sending to {}", moving.other.name) } else { format!("{} of {} {way} {}", size(moving.done), size(moving.total), moving.other.name) };
            let id = moving.id;
            let pressed = theme.control_active;
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_h(px(76.))
                    .pl(px(14.))
                    .pr(px(10.))
                    .py(px(10.))
                    .child(tile(moving.what.icon(), 40., theme.accent, theme.on_accent))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(moving.name.clone()))
                            .child(div().my(px(5.)).h(px(6.)).rounded(px(3.)).bg(theme.control_hover).child(div().h_full().rounded(px(3.)).bg(theme.accent_hover).w(relative(part))))
                            .child(div().text_size(px(14.)).line_height(px(19.)).text_color(theme.secondary_label).truncate().child(about)),
                    )
                    .child(div().id(("stop", id as usize)).flex_none().size(px(44.)).rounded(px(22.)).bg(theme.control).active_style(move |style| style.bg(pressed)).flex().items_center().justify_center().child(icon(icons::CLOSE, 20., theme.label)).on_click(cx.listener(move |this, _, _, _| this.service.stop(id))))
                    .into_any_element(),
            );
        }
        for (at, past) in self.past.iter().enumerate() {
            if !rows.is_empty() {
                rows.push(line().into_any_element());
            }
            let action = match past.then {
                Then::Nothing => None,
                Then::Open(_) => Some("Open"),
                Then::Copy(_) => Some("Copy"),
            };
            let pressed = theme.control_active;
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_h(px(64.))
                    .px(px(14.))
                    .py(px(10.))
                    .child(tile(past.what.icon(), 40., theme.control, theme.label))
                    .child(div().flex_1().min_w_0().child(div().truncate().child(past.name.clone())).child(div().text_size(px(14.)).line_height(px(19.)).text_color(theme.secondary_label).truncate().child(past.about.clone())))
                    .children(action.map(|text| {
                        div().id(("past", at)).flex_none().h(px(44.)).px(px(16.)).rounded(px(22.)).bg(theme.control).active_style(move |style| style.bg(pressed)).flex().items_center().font_weight(FontWeight::MEDIUM).text_size(px(15.)).child(text).on_click(cx.listener(move |this, _, _, cx| {
                            match this.past.get(at).map(|past| &past.then) {
                                Some(Then::Open(file)) => this.phone.view(file),
                                Some(Then::Copy(text)) => {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                    this.say("Copied", cx);
                                }
                                _ => {}
                            }
                        }))
                    }))
                    .into_any_element(),
            );
        }
        let is_empty = rows.is_empty();
        div().id("recent").flex_1().min_h_0().overflow_y_scroll().child(if is_empty {
            div().px(px(4.)).text_color(theme.secondary_label).child("What you send and receive shows here.")
        } else {
            div().rounded(px(24.)).rounded_smoothing(1.).bg(theme.raised).children(rows)
        })
    }
}

/// "840 KB", "31 MB", "1.4 GB".
fn size(bytes: u64) -> String {
    match bytes {
        0..1_000_000 => format!("{} KB", bytes.div_ceil(1000)),
        1_000_000..1_000_000_000 => format!("{} MB", bytes / 1_000_000),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

impl Waydrop {
    fn page(&self, page: &Page, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let content = match page {
            Page::Number { name, number } => self.number(name, number, theme, cx),
            Page::Waiting(name) => self.waiting(name, theme),
            Page::Connect => self.connect(theme, cx),
            // Sheets lie over the page they came up from.
            Page::Choose(_) | Page::Home => match self.target().cloned() {
                Some(target) => self.home(&target, theme, cx),
                None => div(),
            },
        };
        // Its depth, as two pages can be there at once.
        div().id(("page", page.depth() as usize)).absolute().top_0().size_full().bg(theme.window).pt(px(52.)).pb(px(28.)).px(px(16.)).child(content)
    }
}

impl Render for Waydrop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.turn();
        let theme = cx.theme().clone();
        if self.turn.is_some() {
            window.request_animation_frame();
        }
        // On whole pixels: text between two would shimmer.
        let scale = window.scale_factor();
        let whole = |length: f32| px((length * scale).round() / scale);
        // Nothing is pressed on a page that's under another.
        let shade = |covers: f32| div().id("shade").absolute().inset_0().occlude().bg(gpui::rgba((0.5 * covers * 255.) as u32));
        let sheet = match (&self.page, &self.turn) {
            (Page::Choose(label), turn) => Some((label.clone(), turn.as_ref().map_or(1., Turn::done))),
            (_, Some(Turn { from: Page::Choose(label), .. })) => Some((label.clone(), 1. - self.turn.as_ref().map_or(1., Turn::done))),
            _ => None,
        };
        let mut pages: Vec<gpui::AnyElement> = Vec::new();
        match &self.turn {
            Some(turn) if sheet.is_none() => {
                let (here, there) = (self.page(&self.page, &theme, cx), self.page(&turn.from, &theme, cx));
                // How much the upper page covers, and which one that is.
                let (covers, lower, upper) = if turn.way == Way::In { (turn.done(), there, here) } else { (1. - turn.done(), here, there) };
                let width = f32::from(window.viewport_size().width);
                pages.push(lower.left(whole(-0.3 * width * covers)).into_any_element());
                pages.push(shade(covers).into_any_element());
                pages.push(upper.left(whole(width * (1. - covers))).into_any_element());
            }
            _ => pages.push(self.page(&self.page, &theme, cx).left_0().into_any_element()),
        }
        if let Some((label, covers)) = sheet {
            let cancel = cx.listener(|this, _: &ClickEvent, _, cx| {
                this.parcel = None;
                cx.notify();
            });
            pages.push(shade(covers).on_click(cancel).into_any_element());
            pages.push(self.choose(&label, &theme, cx).bottom(whole(-self.sheet_height() * (1. - covers))).into_any_element());
        }
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme.window)
            .text_color(theme.label)
            .text_size(px(17.))
            .line_height(px(22.))
            .children(pages)
            .children(self.message.clone().map(|message| {
                div().absolute().left(px(16.)).right(px(16.)).bottom(px(34.)).flex().justify_center().child(div().px(px(18.)).py(px(13.)).rounded(px(22.)).bg(theme.control_hover).text_size(px(15.)).line_height(px(20.)).child(message))
            }))
    }
}

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("waydrop"));
    std::panic::set_hook(Box::new(|info| log::error!("{info}")));
    let phone = Phone(app.clone());
    let keys = app.internal_data_path().expect("Android gives every app a folder");
    let started = Service::start(&phone.name(), Kind::Phone, &keys, &phone.downloads());
    let (service, events) = match started {
        Ok(started) => started,
        Err(error) => {
            log::error!("Waydrop can't start: {error}");
            std::process::exit(1);
        }
    };
    gpui::Application::with_platform(Rc::new(AndroidPlatform::new(app))).run(|cx: &mut App| {
        Theme::black().apply(cx);
        let opened = cx.open_window(WindowOptions::default(), |_, cx| cx.new(|cx| Waydrop::new(phone, service, events, cx)));
        if let Err(error) = opened {
            log::error!("a window can't be opened: {error:#}");
        }
    });
    // Android may start the app again in what's left of this one, which has things made only once.
    std::process::exit(0);
}
