use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui::{
    AnyElement, ClickEvent, Context, Div, Entity, EventEmitter, FontWeight, Subscription, Task,
    Window, div, prelude::*, px,
};
use parking_lot::Mutex;
use rusplay_client::{
    ClientError, Credentials, DiscoveredHost, HostBook, LinkTestProgress, LinkTestResult,
    PeerRecord, Pin,
};
use rusplay_config::{Config, ConfigEnvironment, HostProfile};

use crate::{
    hosts::{
        link_test::{self, LinkTestLines, LinkTestState},
        model::{HostEntry, HostId, HostList},
        profile::{self, ProfileRow, Source},
    },
    notice::{Notice, NoticeRaised, error_chain},
    session::{self, SessionError},
    stats::bitrate_text,
    theme,
    widgets::{
        controls::{
            ButtonStyle, PANEL_PADDING, Tone, button, labelled, nav_row, page_column, page_title,
            panel, panel_heading, segment, segmented, selection_bar, state_text, status_dot,
        },
        text_field::{TextField, TextFieldEvent},
    },
};

#[cfg(all(test, target_os = "linux"))]
mod stage;

const PROFILE_LABEL_WIDTH: f32 = 130.0;
const PIN_WIDTH: f32 = 200.0;
const CHOICES_PER_ROW: usize = 16;
const LINK_TEST_POLL: Duration = Duration::from_millis(100);

#[derive(Clone, Debug)]
pub struct ConnectRequested {
    pub host: HostEntry,
    pub credentials: Credentials,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientBitrateSaved(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostOpened;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Loaded {
    id: HostId,
    name: String,
    address: String,
}

impl Loaded {
    fn of(host: &HostEntry) -> Self {
        Self {
            id: host.id,
            name: host.name.clone(),
            address: host.address.to_string(),
        }
    }
}

struct RunningTest {
    progress: Arc<Mutex<Option<LinkTestProgress>>>,
    cancel: Arc<AtomicBool>,
    _result: Task<()>,
    _poller: Task<()>,
}

impl Drop for RunningTest {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub struct HostsView {
    hosts: HostList,
    book: Option<HostBook>,
    environment: ConfigEnvironment,
    global: Config,
    scan: Option<Task<()>>,
    name_input: Entity<TextField>,
    address_input: Entity<TextField>,
    new_name_input: Entity<TextField>,
    new_address_input: Entity<TextField>,
    pin_input: Entity<TextField>,
    adding: bool,
    loaded: Option<Loaded>,
    link_test: Option<LinkTestState>,
    running_test: Option<RunningTest>,
    streamed: Vec<HostId>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<NoticeRaised> for HostsView {}
impl EventEmitter<ConnectRequested> for HostsView {}
impl EventEmitter<HostOpened> for HostsView {}
impl EventEmitter<ClientBitrateSaved> for HostsView {}

impl HostsView {
    pub fn new(
        default_port: u16,
        environment: ConfigEnvironment,
        global: Config,
        book: Option<HostBook>,
        cx: &mut Context<Self>,
    ) -> Self {
        let name_input = cx.new(|cx| TextField::new("", "Name", cx));
        let address_input = cx.new(|cx| TextField::new("", "192.168.1.20", cx));
        let new_name_input = cx.new(|cx| TextField::new("", "Optional", cx));
        let new_address_input = cx.new(|cx| TextField::new("", "192.168.1.20", cx));
        let pin_input = cx.new(|cx| TextField::new("", "PIN", cx));

        let submissions = [
            (
                &name_input,
                Self::save_changes as fn(&mut Self, &mut Context<Self>),
            ),
            (&address_input, Self::save_changes),
            (&new_name_input, Self::add_host),
            (&new_address_input, Self::add_host),
            (&pin_input, Self::connect),
        ]
        .map(|(input, submit)| {
            cx.subscribe(input, move |this, _, event, cx| {
                if *event == TextFieldEvent::Submitted {
                    submit(this, cx);
                }
            })
        });

        let mut view = Self {
            hosts: book.as_ref().map_or_else(
                || HostList::new(default_port),
                |book| HostList::from_saved(default_port, book.hosts()),
            ),
            book,
            environment,
            global,
            scan: None,
            name_input,
            address_input,
            new_name_input,
            new_address_input,
            pin_input,
            adding: false,
            loaded: None,
            link_test: None,
            running_test: None,
            streamed: Vec::new(),
            _subscriptions: submissions.into(),
        };

        view.settle(cx);
        view
    }

    fn settle(&mut self, cx: &mut Context<Self>) {
        if self.hosts.selected().is_none() {
            self.adding |= !self.new_address_input.read(cx).text().is_empty();
            self.hosts.select(0);
        }

        let current = self.hosts.selected().map(Loaded::of);
        let switched =
            current.as_ref().map(|host| host.id) != self.loaded.as_ref().map(|host| host.id);

        if switched {
            set_text(&self.pin_input, "", cx);
        }

        let (name, address) = current
            .as_ref()
            .map_or(("", ""), |host| (&host.name, &host.address));
        let (loaded_name, loaded_address) = self
            .loaded
            .as_ref()
            .map_or(("", ""), |host| (&host.name, &host.address));

        if switched || self.name_input.read(cx).text() == loaded_name {
            set_text(&self.name_input, name, cx);
        }

        if switched || self.address_input.read(cx).text() == loaded_address {
            set_text(&self.address_input, address, cx);
        }

        self.loaded = current;
        cx.notify();
    }

    fn open_host(&mut self, index: usize, cx: &mut Context<Self>) {
        self.hosts.select(index);
        self.adding = false;
        self.settle(cx);
        cx.emit(HostOpened);
    }

    fn open_adding(&mut self, cx: &mut Context<Self>) {
        self.adding = true;
        cx.emit(HostOpened);
        cx.notify();
    }

    fn cancel_adding(&mut self, cx: &mut Context<Self>) {
        self.adding = false;
        set_text(&self.new_name_input, "", cx);
        set_text(&self.new_address_input, "", cx);
        cx.notify();
    }

    pub fn set_streamed(&mut self, hosts: Vec<HostId>, cx: &mut Context<Self>) {
        if !hosts.is_empty()
            && let Some(running) = &self.running_test
        {
            running.cancel.store(true, Ordering::Relaxed);
        }

        self.streamed = hosts;
        cx.notify();
    }

    fn testing(&self, id: HostId) -> bool {
        self.link_test
            .as_ref()
            .is_some_and(|state| state.is_running_for(id))
    }

    fn test_link(&mut self, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.selected().cloned() else {
            return;
        };
        let Some(peer) = host.peer.clone() else {
            notify(
                Notice::Failure(format!("Pair with {} before testing the link", host.name)),
                cx,
            );
            return;
        };

        if self.running_test.is_some() || self.streamed.contains(&host.id) {
            return;
        }

        let progress = Arc::new(Mutex::new(None));
        let cancel = Arc::new(AtomicBool::new(false));
        let environment = self.environment.clone();

        let (slot, cancelled) = (Arc::clone(&progress), Arc::clone(&cancel));
        let address = host.address;
        let id = host.id;

        let testing = cx.background_spawn(async move {
            session::test_link(
                &environment,
                address,
                &Credentials::Peer(peer),
                |update| *slot.lock() = Some(update),
                &cancelled,
            )
        });
        let result = cx.spawn(async move |this, cx| {
            let outcome = testing.await;

            this.update(cx, |this, cx| this.link_tested(&host, outcome, cx))
                .ok();
        });
        let poller = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LINK_TEST_POLL).await;

                if this.update(cx, Self::poll_link_test).is_err() {
                    break;
                }
            }
        });

        self.link_test = Some(LinkTestState::Running {
            host: id,
            progress: None,
        });
        self.running_test = Some(RunningTest {
            progress,
            cancel,
            _result: result,
            _poller: poller,
        });
        cx.notify();
    }

    fn poll_link_test(&mut self, cx: &mut Context<Self>) {
        let Some(running) = &self.running_test else {
            return;
        };
        let latest = *running.progress.lock();

        if let Some(LinkTestState::Running { progress, .. }) = &mut self.link_test
            && *progress != latest
        {
            *progress = latest;
            cx.notify();
        }
    }

    fn link_tested(
        &mut self,
        host: &HostEntry,
        outcome: Result<LinkTestResult, SessionError>,
        cx: &mut Context<Self>,
    ) {
        self.running_test = None;

        match outcome {
            Ok(result) => {
                let lines = link_test::result_lines(&result);

                notify(
                    Notice::Info(format!("Link to {}: {}", host.name, lines.headline)),
                    cx,
                );
                self.link_test = Some(LinkTestState::Done {
                    host: host.id,
                    result,
                });
            }

            Err(SessionError::Client(ClientError::LinkTestCancelled)) => {
                self.link_test = None;
                notify(
                    Notice::Info(format!("Link test of {} cancelled", host.name)),
                    cx,
                );
            }

            Err(error) => {
                self.link_test = None;
                notify(
                    Notice::Failure(format!(
                        "Could not test the link to {}: {}",
                        host.name,
                        error_chain(&error)
                    )),
                    cx,
                );
            }
        }

        cx.notify();
    }

    fn cancel_link_test(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = &self.running_test {
            running.cancel.store(true, Ordering::Relaxed);
        }

        cx.notify();
    }

    fn dismiss_link_test(&mut self, cx: &mut Context<Self>) {
        if self.running_test.is_none() {
            self.link_test = None;
        }

        cx.notify();
    }

    fn use_link_test(&mut self, cx: &mut Context<Self>) {
        let Some(LinkTestState::Done { result, .. }) = &self.link_test else {
            return;
        };
        let kbps = result.suggested_kbps;

        match session::save_client_bitrate(&self.environment, kbps) {
            Ok(path) => {
                self.link_test = None;
                self.global.video.bitrate_kbps = kbps;
                cx.emit(ClientBitrateSaved(kbps));
                notify(
                    Notice::Info(format!(
                        "Bitrate set to {} in {}",
                        bitrate_text(kbps),
                        path.display()
                    )),
                    cx,
                );
            }

            Err(error) => notify(
                Notice::Failure(format!(
                    "Could not save the bitrate: {}",
                    error_chain(&error)
                )),
                cx,
            ),
        }

        cx.notify();
    }

    pub fn remember_peer(&mut self, id: HostId, peer: PeerRecord, cx: &mut Context<Self>) -> bool {
        let remembered = self.hosts.remember_peer(id, peer);

        if remembered {
            self.persist(cx);
            set_text(&self.pin_input, "", cx);
            cx.notify();
        }

        remembered
    }

    pub fn request_connection(&mut self, target: &str, cx: &mut Context<Self>) {
        match self.hosts.find(target) {
            Ok(index) => {
                self.open_host(index, cx);
                self.connect(cx);
            }

            Err(error) => notify(Notice::Failure(error.to_string()), cx),
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.reload_global(cx);

        if self.scan.is_some() {
            return;
        }

        let environment = self.environment.clone();
        let scanning = cx.background_spawn(async move { session::discover(&environment) });

        self.scan = Some(cx.spawn(async move |this, cx| {
            let result = scanning.await;

            this.update(cx, |this, cx| this.scanned(result, cx)).ok();
        }));
        cx.notify();
    }

    fn reload_global(&mut self, cx: &mut Context<Self>) {
        match session::load_client_config(&self.environment) {
            Ok(global) => self.global = global,
            Err(error) => notify(
                Notice::Failure(format!(
                    "Could not load the client config for the host profiles: {}",
                    error_chain(&error)
                )),
                cx,
            ),
        }
    }

    fn set_selected_profile(&mut self, profile: HostProfile, cx: &mut Context<Self>) {
        let Some(index) = self.hosts.selected_index() else {
            return;
        };

        if let Err(error) = profile.apply(&self.global) {
            notify(
                Notice::Failure(format!(
                    "That override does not work with the client config: {}",
                    error_chain(&error)
                )),
                cx,
            );
            return;
        }

        self.hosts.set_profile(index, profile);
        self.persist(cx);
        cx.notify();
    }

    fn scanned(
        &mut self,
        result: Result<Vec<DiscoveredHost>, SessionError>,
        cx: &mut Context<Self>,
    ) {
        self.scan = None;

        match result {
            Ok(found) => {
                let before = self.hosts.saved_hosts();

                self.hosts.merge_discovered(&found);

                if self.hosts.saved_hosts() != before {
                    self.persist(cx);
                }
            }

            Err(error) => notify(
                Notice::Failure(format!("Could not scan for hosts: {}", error_chain(&error))),
                cx,
            ),
        }

        self.settle(cx);
    }

    fn persist(&mut self, cx: &mut Context<Self>) {
        let Some(book) = &mut self.book else {
            return;
        };

        if let Err(error) = book.save(self.hosts.saved_hosts()) {
            notify(
                Notice::Failure(format!(
                    "Could not save the host book: {}",
                    error_chain(&error)
                )),
                cx,
            );
        }
    }

    fn edits(&self, cx: &Context<Self>) -> Edits {
        let changed = |input: &Entity<TextField>, loaded: fn(&Loaded) -> &str| {
            self.loaded
                .as_ref()
                .is_some_and(|host| input.read(cx).text() != loaded(host))
        };

        Edits {
            name: changed(&self.name_input, |host| &host.name),
            address: changed(&self.address_input, |host| &host.address),
        }
    }

    fn save_changes(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.hosts.selected_index() else {
            return;
        };
        let edits = self.edits(cx);
        let name = self.name_input.read(cx).text().to_owned();
        let address = self.address_input.read(cx).text().to_owned();

        let renamed = if edits.name {
            self.hosts.rename(index, &name)
        } else {
            Ok(())
        };
        let moved = if edits.address {
            self.hosts.set_address(index, &address)
        } else {
            Ok(())
        };

        self.name_input
            .update(cx, |input, cx| input.set_invalid(renamed.is_err(), cx));
        self.address_input
            .update(cx, |input, cx| input.set_invalid(moved.is_err(), cx));

        if (edits.name && renamed.is_ok()) || (edits.address && moved.is_ok()) {
            self.persist(cx);
        }

        if renamed.is_ok() {
            self.reload_name(cx);
        }

        if moved.is_ok() {
            self.reload_address(cx);
        }

        if let Err(error) = renamed.and(moved) {
            notify(Notice::Failure(error.to_string()), cx);
        }

        cx.notify();
    }

    fn reload_name(&mut self, cx: &mut Context<Self>) {
        if let (Some(host), Some(loaded)) = (self.hosts.selected(), &mut self.loaded) {
            loaded.name.clone_from(&host.name);
            set_text(&self.name_input, &host.name, cx);
        }
    }

    fn reload_address(&mut self, cx: &mut Context<Self>) {
        if let (Some(host), Some(loaded)) = (self.hosts.selected(), &mut self.loaded) {
            loaded.address = host.address.to_string();
            set_text(&self.address_input, &loaded.address, cx);
        }
    }

    fn forget_selected_pairing(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.hosts.selected_index() else {
            return;
        };

        if self.hosts.forget_pairing(index) {
            self.persist(cx);
            notify(
                Notice::Info("Forgot the pairing; the host needs a new PIN".to_owned()),
                cx,
            );
            cx.notify();
        }
    }

    fn add_host(&mut self, cx: &mut Context<Self>) {
        let name = self.new_name_input.read(cx).text().to_owned();
        let address = self.new_address_input.read(cx).text().to_owned();

        let result = self.hosts.add(&name, &address);

        self.new_address_input
            .update(cx, |input, cx| input.set_invalid(result.is_err(), cx));

        match result {
            Ok(_) => {
                self.cancel_adding(cx);
                self.persist(cx);
                self.settle(cx);
            }

            Err(error) => notify(Notice::Failure(error.to_string()), cx),
        }
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        let Some(host) = self.hosts.selected().cloned() else {
            return;
        };

        if self.testing(host.id) {
            notify(
                Notice::Info(format!(
                    "Testing the link to {}; cancel the test to connect now",
                    host.name
                )),
                cx,
            );
            return;
        }

        let credentials = if let Some(peer) = &host.peer {
            Credentials::Peer(peer.clone())
        } else {
            let parsed = Pin::parse(self.pin_input.read(cx).text());

            self.pin_input
                .update(cx, |input, cx| input.set_invalid(parsed.is_err(), cx));
            match parsed {
                Ok(pin) => Credentials::Pin(pin),

                Err(error) => {
                    notify(
                        Notice::Failure(format!("Pair with {} first: {error}", host.name)),
                        cx,
                    );
                    return;
                }
            }
        };

        cx.emit(ConnectRequested { host, credentials });
    }

    fn remove_selected(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.hosts.selected_index() else {
            return;
        };

        self.hosts.remove(index);
        self.persist(cx);
        self.settle(cx);
    }

    pub fn render_sidebar(&self, active: bool, cx: &mut Context<Self>) -> Div {
        let scanning = self.scan.is_some();
        let refresh = div()
            .id("refresh-hosts")
            .flex_none()
            .text_xs()
            .text_color(theme::text_faint())
            .map(|this| {
                if scanning {
                    this.child("Scanning\u{2026}")
                } else {
                    this.cursor_pointer()
                        .hover(|style| style.text_color(theme::text()))
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))
                        .child("Refresh")
                }
            });
        let rows: Vec<_> = self
            .hosts
            .entries()
            .iter()
            .enumerate()
            .map(|(index, host)| self.render_host(index, host, active, cx))
            .collect();

        div()
            .flex()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px_5()
                    .pt_2()
                    .pb_1p5()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text_faint())
                            .child("Hosts"),
                    )
                    .child(refresh),
            )
            .child(
                div()
                    .id("host-list")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .gap_0p5()
                    .px_2()
                    .pb_2()
                    .overflow_y_scroll()
                    .children(rows)
                    .child(
                        nav_row("add-host-row", active && self.shows_adding())
                            .on_click(cx.listener(|this, _, _, cx| this.open_adding(cx)))
                            .child("Add host\u{2026}"),
                    ),
            )
    }

    fn shows_adding(&self) -> bool {
        self.adding || self.hosts.selected().is_none()
    }

    fn render_host(
        &self,
        index: usize,
        host: &HostEntry,
        active: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let selected = active && !self.shows_adding() && self.hosts.selected_index() == Some(index);
        let (state, tone) = self.state_of(host);

        nav_row(("host", index), selected)
            .on_click(cx.listener(move |this, _, _, cx| this.open_host(index, cx)))
            .child(div().flex_1().min_w_0().truncate().child(host.name.clone()))
            .child(state_text(state, tone))
    }

    fn state_of(&self, host: &HostEntry) -> (&'static str, Tone) {
        if self.testing(host.id) {
            ("Testing link", Tone::Neutral)
        } else {
            host_state(host)
        }
    }

    fn render_adding(&self, cx: &mut Context<Self>) -> Div {
        let known = !self.hosts.entries().is_empty();

        page_column()
            .child(page_title("Add host"))
            .when(!known, |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(theme::text_muted())
                        .child("No host has been found on this network. Hosts that are running appear in the list on their own."),
                )
            })
            .child(
                panel()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .gap_4()
                            .child(
                                labelled("Address", self.new_address_input.clone())
                                    .flex_1()
                                    .min_w_0(),
                            )
                            .child(
                                labelled("Name", self.new_name_input.clone())
                                    .flex_1()
                                    .min_w_0(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                button("add-host", "Add host", ButtonStyle::Primary, true)
                                    .on_click(cx.listener(|this, _, _, cx| this.add_host(cx))),
                            )
                            .when(known, |this| {
                                this.child(
                                    button("cancel-add", "Cancel", ButtonStyle::Quiet, true)
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.cancel_adding(cx)),
                                        ),
                                )
                            }),
                    ),
            )
    }

    fn render_detail(&self, host: &HostEntry, cx: &mut Context<Self>) -> Div {
        let link_test = self
            .link_test
            .as_ref()
            .filter(|state| state.host() == host.id);

        page_column()
            .child(self.render_heading(host, cx))
            .children(host.peer.is_none().then(|| self.render_pairing(host, cx)))
            .children(link_test.map(|state| self.render_link_test(state, cx)))
            .child(self.render_profile(host, cx))
            .child(self.render_editor(host, cx))
    }

    fn render_heading(&self, host: &HostEntry, cx: &mut Context<Self>) -> Div {
        let testing = self.testing(host.id);
        let can_test = self.running_test.is_none() && !self.streamed.contains(&host.id);
        let showing_result = self
            .link_test
            .as_ref()
            .is_some_and(|state| state.host() == host.id && !state.is_running());
        let connect_style = if showing_result {
            ButtonStyle::Secondary
        } else {
            ButtonStyle::Primary
        };
        let (state, tone) = self.state_of(host);
        let detail = if host.busy {
            format!("{} \u{b7} in a session with another client", host.address)
        } else {
            host.address.to_string()
        };

        div()
            .flex()
            .items_start()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap_1()
                    .child(page_title(host.name.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_sm()
                            .font_features(theme::tabular())
                            .text_color(theme::text_muted())
                            .child(status_dot(tone))
                            .child(div().flex_none().text_color(tone.color()).child(state))
                            .child(div().min_w_0().truncate().child(detail)),
                    ),
            )
            .when(host.peer.is_some(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .child(
                            button("test-link", "Test link", ButtonStyle::Secondary, can_test)
                                .on_click(cx.listener(|this, _, _, cx| this.test_link(cx))),
                        )
                        .child(
                            button("connect", "Connect", connect_style, !testing)
                                .px_5()
                                .on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
                        ),
                )
            })
    }

    fn render_pairing(&self, host: &HostEntry, cx: &mut Context<Self>) -> Div {
        panel()
            .child(panel_heading("Pair", None))
            .child(
                div()
                    .pb_3()
                    .text_sm()
                    .text_color(theme::text_muted())
                    .child(format!(
                        "Start hosting on {} and enter the PIN it shows. Later connects need no PIN.",
                        host.name
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(PIN_WIDTH)).child(self.pin_input.clone()))
                    .child(
                        button("connect", "Pair and connect", ButtonStyle::Primary, true)
                            .on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
                    ),
            )
    }

    fn render_profile(&self, host: &HostEntry, cx: &mut Context<Self>) -> Div {
        let rows: Vec<_> = profile::rows(&host.profile, &self.global)
            .into_iter()
            .enumerate()
            .map(|(position, row)| Self::render_profile_row(position, row, cx))
            .collect();
        let overridden = !host.profile.is_empty();
        let reset = overridden.then(|| {
            button(
                "clear-profile",
                "Reset all to global",
                ButtonStyle::Quiet,
                true,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.set_selected_profile(HostProfile::default(), cx);
            }))
            .into_any_element()
        });

        panel()
            .pb_1()
            .child(panel_heading("Settings for this host", reset))
            .children(rows)
    }

    fn render_profile_row(
        position: usize,
        row: ProfileRow,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let global = row.global;
        let choices: Vec<_> = row
            .choices
            .into_iter()
            .enumerate()
            .map(|(choice_position, choice)| {
                let result = choice.result;
                let label = if choice_position == 0 {
                    format!("{} \u{b7} {global}", choice.label)
                } else {
                    choice.label.to_owned()
                };

                segment(
                    (
                        "profile-choice",
                        position * CHOICES_PER_ROW + choice_position,
                    ),
                    label,
                    choice.selected,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_selected_profile(result.clone(), cx);
                }))
            })
            .collect();

        div()
            .relative()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .mx(px(-PANEL_PADDING))
            .px(px(PANEL_PADDING))
            .py_2()
            .border_t_1()
            .border_color(theme::rule())
            .when(row.source == Source::Override, |this| {
                this.child(selection_bar())
            })
            .child(
                div()
                    .w(px(PROFILE_LABEL_WIDTH))
                    .flex_none()
                    .text_sm()
                    .text_color(theme::text())
                    .child(row.label),
            )
            .child(segmented(choices).min_w_0())
    }

    fn render_link_test(&self, state: &LinkTestState, cx: &mut Context<Self>) -> AnyElement {
        let cancelling = self
            .running_test
            .as_ref()
            .is_some_and(|running| running.cancel.load(Ordering::Relaxed));

        let (lines, actions) = match state {
            LinkTestState::Running { progress, .. } => {
                let lines = if cancelling {
                    LinkTestLines {
                        headline: "Cancelling the link test".to_owned(),
                        ..link_test::running_lines(progress.as_ref())
                    }
                } else {
                    link_test::running_lines(progress.as_ref())
                };
                let cancel = button(
                    "cancel-link-test",
                    "Cancel",
                    ButtonStyle::Quiet,
                    !cancelling,
                )
                .on_click(cx.listener(|this, _, _, cx| this.cancel_link_test(cx)));

                (lines, vec![cancel.into_any_element()])
            }

            LinkTestState::Done { result, .. } => {
                let apply = button(
                    "use-link-test",
                    link_test::use_label(result),
                    ButtonStyle::Primary,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| this.use_link_test(cx)));
                let dismiss = button("dismiss-link-test", "Dismiss", ButtonStyle::Quiet, true)
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss_link_test(cx)));

                (
                    link_test::result_lines(result),
                    vec![apply.into_any_element(), dismiss.into_any_element()],
                )
            }
        };

        panel()
            .child(panel_heading("Link test", None))
            .child(
                div()
                    .text_sm()
                    .font_features(theme::tabular())
                    .text_color(theme::text())
                    .child(lines.headline),
            )
            .child(
                div()
                    .pt_1()
                    .text_xs()
                    .font_features(theme::tabular())
                    .text_color(theme::text_muted())
                    .child(lines.detail),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .pt_4()
                    .children(actions),
            )
            .into_any_element()
    }

    fn render_editor(&self, host: &HostEntry, cx: &mut Context<Self>) -> Div {
        let edited = self.edits(cx).any();
        let paired = host.peer.is_some();

        panel()
            .child(panel_heading("Name and address", None))
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(labelled("Name", self.name_input.clone()).flex_1().min_w_0())
                    .child(
                        labelled("Address", self.address_input.clone())
                            .flex_1()
                            .min_w_0(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt_4()
                    .child(
                        button("save-host", "Save changes", ButtonStyle::Secondary, edited)
                            .on_click(cx.listener(|this, _, _, cx| this.save_changes(cx))),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .when(paired, |this| {
                                this.child(
                                    button(
                                        "forget-pairing",
                                        "Forget pairing",
                                        ButtonStyle::Danger,
                                        true,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| this.forget_selected_pairing(cx),
                                    )),
                                )
                            })
                            .child(
                                button("remove-host", "Remove", ButtonStyle::Danger, true)
                                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                                        if event.click_count() == 1 {
                                            this.remove_selected(cx);
                                        }
                                    })),
                            ),
                    ),
            )
    }
}

impl Render for HostsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.hosts.selected().filter(|_| !self.adding) {
            Some(host) => self.render_detail(host, cx),
            None => self.render_adding(cx),
        };

        div()
            .id("hosts-page")
            .size_full()
            .overflow_y_scroll()
            .child(content)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Edits {
    name: bool,
    address: bool,
}

impl Edits {
    const fn any(self) -> bool {
        self.name || self.address
    }
}

fn set_text(input: &Entity<TextField>, text: &str, cx: &mut Context<HostsView>) {
    input.update(cx, |input, cx| {
        input.set_text(text, cx);
        input.set_invalid(false, cx);
    });
}

const fn host_state(host: &HostEntry) -> (&'static str, Tone) {
    match (host.busy, host.peer.is_some(), host.online) {
        (true, ..) => ("Busy", Tone::Warning),
        (false, true, true) => ("Paired", Tone::Live),
        (false, _, false) => ("Not seen", Tone::Neutral),
        (false, false, true) => ("Not paired", Tone::Neutral),
    }
}

fn notify(notice: Notice, cx: &mut Context<HostsView>) {
    cx.emit(NoticeRaised(notice));
}
