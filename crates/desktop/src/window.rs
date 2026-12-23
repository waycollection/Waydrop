//! The window: a place to drop files on the left, what went and came on the right. A device is
//! connected on a page of its own.

use crate::{fonts, icons, system};
use futures::{StreamExt, channel::mpsc::UnboundedReceiver};
use std::{path::PathBuf, time::Duration};
use waydrop_service::{Device, Event, Id, Key, Kind, Question, Service, Source, Turn, Way, What, label, size};
use waykit::{
    ActiveTheme as _, AnyElement, ClickEvent, ClipboardItem, Context, Div, ExternalPaths, FontWeight, IntoElement, PathPromptOptions, Render, Rgba, SharedString, Stateful, Theme,
    Window,
    components::{Button, ButtonSize, ButtonStyle, ProgressBar},
    div,
    prelude::*,
    px, relative, svg,
};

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

/// What's in the window, with what it shows: a page that's leaving still has to be drawn when
/// what it was about is gone.
#[derive(Clone, PartialEq)]
enum Page {
    Main,
    Connect,
    Waiting(SharedString),
    Number { name: SharedString, number: SharedString },
}

impl Page {
    fn depth(&self) -> u8 {
        match self {
            Page::Main => 0,
            Page::Connect => 1,
            Page::Waiting(_) => 2,
            Page::Number { .. } => 3,
        }
    }
}

pub struct Waydrop {
    service: Service,
    page: Page,
    turn: Option<Turn<Page>>,
    paired: Vec<Device>,
    /// Devices that are there, paired or not.
    near: Vec<Device>,
    /// Which paired device things go to.
    target: Option<Key>,
    moving: Vec<Moving>,
    past: Vec<Past>,
    question: Option<Question>,
    /// Asked to pair, or accepted here: the other side has yet to answer.
    waits_for: Option<SharedString>,
    connecting: bool,
    message: Option<SharedString>,
    messages: usize,
    is_active: bool,
}

impl Waydrop {
    pub fn new(service: Service, mut events: UnboundedReceiver<Event>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.next().await {
                if this.update(cx, |this, cx| this.happened(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while this.update(cx, |this, _| this.service.look()).is_ok() {
                cx.background_executor().timer(Duration::from_secs(4)).await;
            }
        })
        .detach();
        cx.observe_window_activation(window, |this, window, _| this.is_active = window.is_window_active()).detach();
        let paired = service.paired();
        Self {
            page: if paired.is_empty() { Page::Connect } else { Page::Main },
            turn: None,
            target: paired.last().map(|device| device.key),
            service,
            paired,
            near: Vec::new(),
            moving: Vec::new(),
            past: Vec::new(),
            question: None,
            waits_for: None,
            connecting: false,
            message: None,
            messages: 0,
            is_active: true,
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
                if !self.is_active {
                    system::arrived(format!("{} wants to connect", question.name), "Open Waydrop to accept or decline.".into(), None, false);
                }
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
            Event::Progress { id, other, incoming, names, done, total } => match self.moving.iter_mut().find(|moving| moving.id == id) {
                Some(moving) => (moving.done, moving.total) = (done, total),
                None => {
                    let (name, what) = label(&names.iter().map(String::as_str).collect::<Vec<_>>());
                    self.moving.push(Moving { id, name: name.into(), what, other, incoming, done, total });
                }
            },
            Event::Sent { id, to } => {
                if let Some(moving) = self.ended(id) {
                    self.remember(moving.name, moving.what, format!("To {}", to.name), Then::Nothing);
                }
            }
            Event::Received { id, from, files } => {
                self.ended(id);
                let names: Vec<_> = files.iter().map(|file| file.file_name().unwrap_or_default().to_string_lossy()).collect();
                let (name, what) = label(&names.iter().map(|name| name.as_ref()).collect::<Vec<_>>());
                let first = files.into_iter().next();
                if !self.is_active {
                    system::arrived(format!("{name} from {}", from.name), "Saved in Downloads".into(), first.clone(), what == What::Photo);
                }
                self.remember(name.into(), what, format!("From {}", from.name), first.map_or(Then::Nothing, Then::Open));
            }
            Event::Text { from, text } => {
                if !self.is_active {
                    system::arrived(format!("Copied text from {}", from.name), "Open Waydrop to copy it here.".into(), None, false);
                }
                self.remember("Copied text".into(), What::Text, format!("From {}", from.name), Then::Copy(text));
            }
            Event::Failed { id, why } => {
                let moving = self.ended(id);
                match why {
                    Some(why) => self.say(why, cx),
                    None if moving.is_some_and(|moving| moving.incoming) => self.say("Stopped", cx),
                    None => {}
                }
            }
        }
        cx.notify();
    }

    fn ended(&mut self, id: Id) -> Option<Moving> {
        let at = self.moving.iter().position(|moving| moving.id == id)?;
        Some(self.moving.remove(at))
    }

    fn send_files(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let Some(to) = self.target().cloned() else { return };
        let files: Vec<_> = paths.iter().filter(|path| path.is_file()).filter_map(|path| Source::open(path).ok()).collect();
        if paths.iter().any(|path| path.is_dir()) {
            self.say("Folders can't be sent yet, only files", cx);
        } else if files.len() < paths.len() {
            self.say("Some files couldn't be opened", cx);
        }
        if files.is_empty() {
            return;
        }
        let (name, what) = label(&files.iter().map(|file| file.name.as_str()).collect::<Vec<_>>());
        let id = self.service.send(files, to.clone());
        self.moving.push(Moving { id, name: name.into(), what, other: to, incoming: false, done: 0, total: 0 });
        cx.notify();
    }

    fn choose_files(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Send".into()) });
        cx.spawn(async move |this, cx| {
            let picked = picked.await;
            this.update(cx, |this, cx| match picked {
                Ok(Ok(Some(paths))) => this.send_files(&paths, cx),
                Ok(Err(_)) => this.say("No app to pick files with answered. You can drop them here.", cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    fn send_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else { return self.say("Nothing is copied", cx) };
        match (item.text().filter(|text| !text.is_empty()), self.target().cloned()) {
            (Some(text), Some(to)) => {
                let id = self.service.send_text(text, to.clone());
                self.moving.push(Moving { id, name: "Copied text".into(), what: What::Text, other: to, incoming: false, done: 0, total: 0 });
                cx.notify();
            }
            _ => self.say("Only copied text can be sent", cx),
        }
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

    /// The page that what's going on asks for.
    fn wanted(&self) -> Page {
        if let Some(question) = &self.question {
            return Page::Number { name: question.name.clone().into(), number: question.number.clone().into() };
        }
        if let Some(name) = &self.waits_for {
            return Page::Waiting(name.clone());
        }
        if self.paired.is_empty() || self.connecting { Page::Connect } else { Page::Main }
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
        let way = if self.page.depth() > from.depth() { Way::In } else { Way::Out };
        // Turned around halfway, it goes back from where it is.
        let start = self.turn.take().filter(|turn| turn.from == self.page).map_or(0., |turn| 1. - turn.done());
        self.turn = Some(Turn::new(from, way, start));
    }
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

fn icon_of(what: What) -> &'static [u8] {
    match what {
        What::Photo => icons::PHOTO,
        What::Video => icons::VIDEO,
        What::File => icons::FILE,
        What::Text => icons::CLIPBOARD,
    }
}

fn tile(data: &'static [u8], size: f32, background: Rgba, color: Rgba) -> Div {
    div().flex_none().size(px(size)).rounded(px(size * 0.28)).rounded_smoothing(1.).bg(background).flex().items_center().justify_center().child(icon(data, (size * 0.52).round(), color))
}

fn heading(text: impl IntoElement, size: f32) -> Div {
    div().font_family(fonts::DISPLAY).text_size(px(size)).line_height(px((size * 1.25).round())).font_weight(FontWeight::BOLD).child(text)
}

impl Waydrop {
    /// In the middle of the window: everything about connecting.
    fn middle(content: impl IntoElement) -> Div {
        div().size_full().flex().items_center().justify_center().child(content)
    }

    fn number(&self, name: &SharedString, number: &SharedString, theme: &Theme, cx: &mut Context<Self>) -> Div {
        Self::middle(
            div()
                .w(px(420.))
                .flex()
                .flex_col()
                .items_center()
                .text_center()
                .gap(px(26.))
                .child(tile(icons::PHONE, 76., theme.accent, theme.on_accent))
                .child(
                    div()
                        .child(heading(format!("Connect to {name}"), 26.))
                        .child(div().pt(px(6.)).text_color(theme.secondary_label).child("Does it show the same number? Accept on both.")),
                )
                .child(div().font_family(fonts::DISPLAY).text_size(px(68.)).line_height(px(76.)).font_weight(FontWeight::SEMIBOLD).child(number.clone()))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .gap(px(10.))
                        .child(div().flex_1().child(Button::new("decline", "Decline").size(ButtonSize::ExtraLarge).full_width(true).on_click(cx.listener(|this, _, _, cx| this.answer(false, cx)))))
                        .child(div().flex_1().child(Button::new("accept", "Accept").style(ButtonStyle::Prominent).size(ButtonSize::ExtraLarge).full_width(true).on_click(cx.listener(|this, _, _, cx| this.answer(true, cx))))),
                ),
        )
    }

    fn waiting(&self, name: &SharedString, theme: &Theme) -> Div {
        Self::middle(
            div()
                .text_center()
                .child(heading(format!("Waiting for {name}"), 26.))
                .child(div().pt(px(6.)).text_color(theme.secondary_label).child("Accept there too.")),
        )
    }

    fn connect(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let others: Vec<_> = self.near.iter().filter(|device| !self.paired.iter().any(|paired| paired.key == device.key)).cloned().collect();
        let none = others.is_empty();
        Self::middle(
            div()
                .w(px(420.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .text_center()
                        .pb(px(14.))
                        .child(heading("Connect your phone", 26.))
                        .child(div().pt(px(6.)).text_color(theme.secondary_label).child("Open Waydrop on it, on the same Wi-Fi.")),
                )
                .children(others.into_iter().enumerate().map(|(at, device)| {
                    let (key, name) = (device.key, SharedString::from(device.name.clone()));
                    let (hovered, pressed) = (theme.control, theme.control_hover);
                    div()
                        .id(("device", at))
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .p(px(12.))
                        .rounded(px(20.))
                        .rounded_smoothing(1.)
                        .bg(theme.raised)
                        .hover(move |style| style.bg(hovered))
                        .active_style(move |style| style.bg(pressed))
                        .child(tile(kind_icon(device.kind), 44., theme.control_hover, theme.label))
                        .child(div().flex_1().min_w_0().child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).truncate().child(device.name)).child(div().text_size(px(13.)).text_color(theme.secondary_label).child("Click to connect")))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.waits_for = Some(name.clone());
                            this.service.pair(key);
                            cx.notify();
                        }))
                }))
                .when(none, |list| list.child(div().py(px(28.)).text_center().text_color(theme.secondary_label).child("Looking for devices…")))
                .when(!self.paired.is_empty(), |list| {
                    list.child(div().pt(px(8.)).flex().justify_center().child(Button::new("back", "Back").size(ButtonSize::Large).on_click(cx.listener(|this, _, _, cx| {
                        this.connecting = false;
                        cx.notify();
                    }))))
                }),
        )
    }

    fn main(&self, target: &Device, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let is_near = self.service.is_near(&target.key);
        let (lit, edge, key) = (theme.selection, theme.accent_hover, target.key);
        let name = target.name.clone();
        let place = div()
            .id("place")
            .flex_1()
            .min_h_0()
            .rounded(px(30.))
            .rounded_smoothing(1.)
            .border_2()
            .border_color(theme.raised)
            .bg(theme.raised)
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(lit).border_color(edge))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .text_center()
            .gap(px(18.))
            .px(px(20.))
            .child(if is_near {
                tile(kind_icon(target.kind), 104., theme.accent, theme.on_accent)
            } else {
                tile(kind_icon(target.kind), 104., theme.control_hover, theme.label)
            })
            .child(
                div()
                    .max_w_full()
                    .child(heading(div().truncate().child(name), 26.))
                    .child(div().pt(px(6.)).text_color(theme.secondary_label).child(if is_near { "Drop files here to send them" } else { "Looking for it. Is Waydrop open there?" })),
            )
            .when(self.paired.len() > 1, |place| {
                place.child(Button::new("next", "Another device").size(ButtonSize::Regular).on_click(cx.listener(move |this, _, _, cx| {
                    let at = this.paired.iter().position(|device| device.key == key).unwrap_or(0);
                    this.target = Some(this.paired[(at + 1) % this.paired.len()].key);
                    cx.notify();
                })))
            });
        div()
            .size_full()
            .p(px(20.))
            .flex()
            .gap(px(20.))
            // Anywhere in the window is right: nobody aims while dragging.
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div().h(px(36.)).pl(px(4.)).flex().items_center().justify_between().child(heading("Waydrop", 24.)).child(Button::icon_only("add", icons::PLUS, "Connect another device").size(ButtonSize::Large).on_click(cx.listener(|this, _, _, cx| {
                            this.connecting = true;
                            cx.notify();
                        }))),
                    )
                    .child(place)
                    .child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .child(div().flex_1().child(Button::new("choose", "Choose files").icon(icons::FILE).style(ButtonStyle::Prominent).size(ButtonSize::ExtraLarge).full_width(true).on_click(cx.listener(|this, _, _, cx| this.choose_files(cx)))))
                            .child(div().flex_1().child(Button::new("clipboard", "Send clipboard").icon(icons::CLIPBOARD).size(ButtonSize::ExtraLarge).full_width(true).on_click(cx.listener(|this, _, _, cx| this.send_clipboard(cx))))),
                    ),
            )
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(14.)).child(div().h(px(36.)).pl(px(4.)).flex().items_center().child(heading("Recent", 17.))).child(self.recent(theme, cx)))
    }

    fn recent(&self, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let second = |text: SharedString| div().text_size(px(13.)).line_height(px(18.)).text_color(theme.secondary_label).truncate().child(text);
        let row = || div().flex().items_center().gap(px(12.)).min_h(px(60.)).px(px(12.)).py(px(9.));
        let mut rows: Vec<AnyElement> = Vec::new();
        for moving in &self.moving {
            let part = if moving.total == 0 { 0. } else { moving.done as f32 / moving.total as f32 };
            let about = match (moving.total, moving.incoming) {
                (0, _) => format!("Sending to {}", moving.other.name),
                (_, incoming) => format!("{} of {} {} {}", size(moving.done), size(moving.total), if incoming { "from" } else { "to" }, moving.other.name),
            };
            let id = moving.id;
            rows.push(
                row()
                    .child(tile(icon_of(moving.what), 38., theme.accent, theme.on_accent))
                    .child(div().flex_1().min_w_0().child(div().truncate().child(moving.name.clone())).child(div().py(px(5.)).child(ProgressBar::new(("progress", id as usize), part))).child(second(about.into())))
                    .child(Button::icon_only(("stop", id as usize), icons::CLOSE, "Stop").size(ButtonSize::Regular).on_click(cx.listener(move |this, _, _, _| this.service.stop(id))))
                    .into_any_element(),
            );
        }
        for (at, past) in self.past.iter().enumerate() {
            let line = row().child(tile(icon_of(past.what), 38., theme.control, theme.label)).child(div().flex_1().min_w_0().child(div().truncate().child(past.name.clone())).child(second(past.about.clone())));
            rows.push(
                match &past.then {
                    Then::Nothing => line,
                    Then::Open(file) => {
                        let (opened, shown) = (file.clone(), file.clone());
                        line.child(Button::new(("open", at), "Open").size(ButtonSize::Regular).on_click(move |_, _, _| system::open(&opened)))
                            .child(Button::new(("folder", at), "Show in folder").size(ButtonSize::Regular).on_click(move |_, _, _| system::show_in_folder(&shown)))
                    }
                    Then::Copy(text) => {
                        let text = text.clone();
                        line.child(Button::new(("copy", at), "Copy").size(ButtonSize::Regular).on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                            this.say("Copied", cx);
                        })))
                    }
                }
                .into_any_element(),
            );
        }
        let list = div().id("recent").flex_1().min_h_0().overflow_y_scroll();
        if rows.is_empty() {
            return list.child(div().pl(px(4.)).text_color(theme.secondary_label).child("What you send and receive shows here."));
        }
        let count = rows.len();
        list.child(div().rounded(px(22.)).rounded_smoothing(1.).bg(theme.raised).children(rows.into_iter().enumerate().map(|(at, row)| div().child(row).when(at + 1 < count, |row| row.child(div().ml(px(62.)).h(px(1.)).bg(theme.separator))))))
    }

    fn page(&self, page: &Page, theme: &Theme, cx: &mut Context<Self>) -> Stateful<Div> {
        let content = match page {
            Page::Number { name, number } => self.number(name, number, theme, cx),
            Page::Waiting(name) => self.waiting(name, theme),
            Page::Connect => self.connect(theme, cx),
            Page::Main => match self.target().cloned() {
                Some(target) => self.main(&target, theme, cx),
                None => div(),
            },
        };
        // Its depth, as two pages can be there at once.
        div().id(("page", page.depth() as usize)).absolute().top_0().size_full().bg(theme.window).child(content)
    }
}

impl Render for Waydrop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.turn();
        let theme = cx.theme().clone();
        let mut pages: Vec<AnyElement> = Vec::new();
        match &self.turn {
            Some(turn) => {
                window.request_animation_frame();
                // On whole pixels: text between two would shimmer.
                let scale = window.scale_factor();
                let whole = |length: f32| px((length * scale).round() / scale);
                let (here, there) = (self.page(&self.page, &theme, cx), self.page(&turn.from, &theme, cx));
                // How much the upper page covers, and which one that is.
                let (covers, lower, upper) = if turn.way == Way::In { (turn.done(), there, here) } else { (1. - turn.done(), here, there) };
                let width = f32::from(window.viewport_size().width);
                pages.push(lower.left(whole(-0.3 * width * covers)).into_any_element());
                pages.push(div().id("shade").absolute().inset_0().occlude().bg(waykit::rgba((0.5 * covers * 255.) as u32)).into_any_element());
                pages.push(upper.left(whole(width * (1. - covers))).into_any_element());
            }
            None => pages.push(self.page(&self.page, &theme, cx).left_0().into_any_element()),
        }
        div()
            .id("window")
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme.window)
            .text_color(theme.label)
            .font(fonts::ui())
            .text_size(px(15.))
            .line_height(px(20.))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.send_files(paths.paths(), cx)))
            .children(pages)
            .children(self.message.clone().map(|message| {
                // Under what went and came: on the left it would cover the buttons.
                div().absolute().left(relative(0.5)).right_0().bottom(px(24.)).px(px(16.)).flex().justify_center().child(div().px(px(18.)).py(px(11.)).rounded(px(21.)).bg(theme.control_hover).child(message))
            }))
    }
}
