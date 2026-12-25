use std::time::Duration;

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, Focusable, FontWeight, KeyBinding,
    MouseButton, Stateful, Subscription, Task, Window, actions, div, prelude::*, px,
};
use rusplay_client::HostBook;
use rusplay_config::{Config, ConfigEnvironment, ConfigRole};

use crate::{
    chrome::{self, Frame},
    cli::Launch,
    hosts::{ClientBitrateSaved, ConnectRequested, HostOpened, HostsView},
    notice::{Notice, NoticeRaised, error_chain},
    session,
    settings::{ClientSettingsSaved, FormModel, SettingsView},
    stream::{DETAILS_WIDTH, StreamEvent, StreamView},
    theme,
    widgets::controls::{ButtonStyle, button, nav_row},
};
#[cfg(any(target_os = "linux", windows))]
use crate::{
    host_page::{HostLaunchPreference, HostPageView},
    settings::HostSettingsSaved,
    widgets::controls::state_text,
};

#[cfg(all(test, target_os = "linux"))]
mod stage;

const TITLEBAR_HEIGHT: f32 = 44.0;
const SIDEBAR_WIDTH: f32 = 232.0;
const TOAST_WIDTH: f32 = 380.0;
const TOAST_MARGIN: f32 = 16.0;
const TOAST_BAR: f32 = 3.0;
const TOAST_BAR_HEIGHT: f32 = 20.0;
const INFO_NOTICE_LIFETIME: Duration = Duration::from_secs(5);
const STREAM_SETTINGS_NOTE: &str =
    "The stream keeps running. Saved bitrate and resolution apply now.";

actions!(rusplay, [FocusNext, FocusPrevious, Quit, ToggleFullscreen]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", FocusNext, None),
        KeyBinding::new("shift-tab", FocusPrevious, None),
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("f11", ToggleFullscreen, None),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Hosts,
    #[cfg(any(target_os = "linux", windows))]
    Hosting,
    Settings,
}

struct ActiveStream {
    view: Entity<StreamView>,
    settings_open: bool,
    _events: Subscription,
}

pub struct RusplayApp {
    page: Page,
    environment: ConfigEnvironment,
    stream: Option<ActiveStream>,
    abandoned: Vec<ActiveStream>,
    exit_on_disconnect: bool,
    hosts: Entity<HostsView>,
    #[cfg(any(target_os = "linux", windows))]
    hosting: Entity<HostPageView>,
    settings: Option<Entity<SettingsView>>,
    notice: Option<Notice>,
    notice_expiry: Option<Task<()>>,
    titlebar_drag: bool,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl RusplayApp {
    pub fn new(
        environment: ConfigEnvironment,
        launch: Launch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut notice = None;

        let config = session::load_client_config(&environment).unwrap_or_else(|error| {
            notice = Some(Notice::Failure(format!(
                "Could not load the client config, using defaults: {}",
                error_chain(&error)
            )));
            Config::default()
        });

        let mut subscriptions = Vec::new();

        let book = HostBook::open(&config.peers)
            .inspect_err(|error| {
                notice = Some(Notice::Failure(format!(
                    "Hosts will not be saved: {}",
                    error_chain(error)
                )));
            })
            .ok();
        let hosts = cx.new(|cx| {
            HostsView::new(
                config.network.port,
                environment.clone(),
                config.clone(),
                book,
                cx,
            )
        });

        hosts.update(cx, HostsView::refresh);
        subscriptions.extend(hosts_subscriptions(&hosts, window, cx));

        #[cfg(any(target_os = "linux", windows))]
        let hosting = cx.new(|cx| HostPageView::new(environment.clone(), cx));

        #[cfg(any(target_os = "linux", windows))]
        subscriptions.extend(host_subscriptions(&hosting, cx));

        let app = cx.weak_entity();

        window.on_window_should_close(cx, move |_, cx| {
            app.update(cx, |this, cx| {
                this.end_stream(cx);
                #[cfg(any(target_os = "linux", windows))]
                this.end_hosting(cx);
            })
            .ok();
            true
        });

        let settings = match FormModel::from_config(&config, ConfigRole::Client) {
            Ok(form) => {
                let settings =
                    cx.new(|cx| SettingsView::new(config, form, environment.clone(), cx));

                subscriptions.extend(settings_subscriptions(&settings, cx));
                Some(settings)
            }

            Err(error) => {
                notice = Some(Notice::Failure(format!(
                    "Settings are unavailable: {}",
                    error_chain(&error)
                )));
                None
            }
        };

        #[cfg(any(target_os = "linux", windows))]
        hosting.update(cx, HostPageView::start_if_requested);

        let mut app = Self {
            page: Page::Hosts,
            environment,
            stream: None,
            abandoned: Vec::new(),
            exit_on_disconnect: launch.exit_on_disconnect,
            hosts,
            #[cfg(any(target_os = "linux", windows))]
            hosting,
            settings,
            notice: None,
            notice_expiry: None,
            titlebar_drag: false,
            focus_handle: cx.focus_handle(),
            _subscriptions: subscriptions,
        };

        if let Some(notice) = notice {
            app.raise(notice, cx);
        }

        if let Some(target) = launch.connect {
            cx.defer_in(window, move |this, _, cx| {
                this.hosts
                    .update(cx, |hosts, cx| hosts.request_connection(&target, cx));
            });
        }

        app
    }

    fn raise(&mut self, notice: Notice, cx: &mut Context<Self>) {
        self.notice_expiry = matches!(notice, Notice::Info(_)).then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(INFO_NOTICE_LIFETIME).await;

                this.update(cx, Self::dismiss_notice).ok();
            })
        });
        self.notice = Some(notice);
        cx.notify();
    }

    fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        cx.notify();
    }

    fn open_page(&mut self, page: Page, cx: &mut Context<Self>) {
        let arriving = self.page != page;

        self.page = page;

        match page {
            Page::Hosts if arriving => self.hosts.update(cx, HostsView::refresh),
            #[cfg(any(target_os = "linux", windows))]
            Page::Hosting => self.hosting.update(cx, HostPageView::refresh),
            Page::Hosts | Page::Settings => {}
        }

        cx.notify();
    }

    fn start_stream(
        &mut self,
        request: ConnectRequested,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stream.is_some() {
            return;
        }

        let attached = session::load_client_config(&self.environment)
            .map_err(session::SessionError::from)
            .and_then(|config| session::merge_profile(&request.host.profile, &config))
            .and_then(|config| {
                session::attach_window(window, &config).map(|attached| (config, attached))
            });
        let (config, attached) = match attached {
            Ok(attached) => attached,

            Err(error) => {
                let message = format!("Could not open the stream view: {}", error_chain(&error));

                if self.exit_on_disconnect {
                    eprintln!("rusplay: {message}");
                    cx.quit();
                }

                self.raise(Notice::Failure(message), cx);
                return;
            }
        };

        let stream = cx.new(|cx| {
            StreamView::new(
                request.host,
                request.credentials,
                config,
                attached,
                window,
                cx,
            )
        });
        let events = cx.subscribe_in(
            &stream,
            window,
            |this, source, event: &StreamEvent, window, cx| {
                this.stream_event(source, event, window, cx);
            },
        );

        window.focus(&stream.focus_handle(cx), cx);

        self.stream = Some(ActiveStream {
            view: stream,
            settings_open: false,
            _events: events,
        });
        self.sync_settings_streaming(cx);
        self.notice = None;
        self.sync_streamed(cx);
        cx.notify();
    }

    fn sync_streamed(&mut self, cx: &mut Context<Self>) {
        let streamed = self
            .stream
            .iter()
            .chain(&self.abandoned)
            .map(|active| active.view.read(cx).host_id())
            .collect();

        self.hosts
            .update(cx, |hosts, cx| hosts.set_streamed(streamed, cx));
    }

    fn stream_event(
        &mut self,
        source: &Entity<StreamView>,
        event: &StreamEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .stream
            .as_ref()
            .is_some_and(|active| active.view == *source);

        match event {
            StreamEvent::Paired { host, name, peer } => {
                let (host, peer) = (*host, peer.clone());

                let remembered = self
                    .hosts
                    .update(cx, |hosts, cx| hosts.remember_peer(host, peer, cx));

                if !remembered {
                    self.raise(Notice::Failure(format!(
                        "Paired with {name}, but it is no longer in the host list, so the pairing was not saved"
                    )), cx);
                }
            }

            StreamEvent::Notice(notice) => self.raise(notice.clone(), cx),
            StreamEvent::OpenSettings if current => self.open_stream_settings(window, cx),
            StreamEvent::OpenSettings => {}

            StreamEvent::Abandoned if current => {
                self.abandoned.extend(self.stream.take());
                self.sync_settings_streaming(cx);
                window.focus(&self.focus_handle, cx);
            }

            StreamEvent::Ended(notice) if current => {
                self.raise(notice.clone(), cx);
                self.stream = None;
                self.sync_settings_streaming(cx);
                window.focus(&self.focus_handle, cx);
            }

            StreamEvent::Abandoned | StreamEvent::Ended(_) => {
                self.abandoned.retain(|active| active.view != *source);
            }
        }

        if let StreamEvent::Ended(notice) = event
            && self.exit_on_disconnect
        {
            if let Notice::Failure(message) = notice {
                eprintln!("rusplay: {message}");
            }

            cx.quit();
        }

        self.sync_streamed(cx);
        cx.notify();
    }

    fn open_stream_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stream) = self.stream.as_mut().filter(|_| self.settings.is_some()) else {
            return;
        };

        stream.settings_open = true;
        window.focus(&self.focus_handle, cx);
    }

    fn back_to_stream(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(stream) = &mut self.stream else {
            return;
        };

        stream.settings_open = false;
        window.focus(&stream.view.focus_handle(cx), cx);
        cx.notify();
    }

    fn sync_settings_streaming(&self, cx: &mut Context<Self>) {
        let streaming = self.stream.is_some();

        if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| settings.set_streaming(streaming, cx));
        }
    }

    fn input_engaged(&self, cx: &App) -> bool {
        self.stream
            .as_ref()
            .is_some_and(|stream| stream.view.read(cx).is_engaged())
    }

    fn end_stream(&mut self, cx: &mut Context<Self>) {
        if let Some(stream) = &self.stream {
            stream.view.update(cx, StreamView::disconnect);
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    fn end_hosting(&mut self, cx: &mut Context<Self>) {
        self.hosting.update(cx, |hosting, _| hosting.shutdown());
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.end_stream(cx);
        #[cfg(any(target_os = "linux", windows))]
        self.end_hosting(cx);
        cx.quit();
    }

    fn render_drag_strip(id: &'static str, frame: Frame, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .h(px(TITLEBAR_HEIGHT))
            .when(frame.is_client(), |this| {
                this.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.titlebar_drag = true),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| this.titlebar_drag = false),
                )
                .on_mouse_move(cx.listener(|this, _, window, _| {
                    if this.titlebar_drag {
                        this.titlebar_drag = false;
                        window.start_window_move();
                    }
                }))
                .on_click(|event, window, _| {
                    if event.click_count() == 2 {
                        window.zoom_window();
                    }
                })
                .on_mouse_down(MouseButton::Right, |event, window, _| {
                    window.show_window_menu(event.position);
                })
            })
    }

    fn render_window_controls(
        frame: Frame,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        frame
            .is_client()
            .then(|| chrome::window_controls(window, cx.listener(|this, _, _, cx| this.close(cx))))
    }

    fn render_sidebar(&self, frame: Frame, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let on_hosts = self.page == Page::Hosts;
        let hosts = self
            .hosts
            .update(cx, |hosts, cx| hosts.render_sidebar(on_hosts, cx));
        #[cfg(any(target_os = "linux", windows))]
        let hosting = Some(self.render_hosting_row(cx));
        #[cfg(not(any(target_os = "linux", windows)))]
        let hosting = None::<Div>;

        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .border_r_1()
            .border_color(theme::rule())
            .bg(theme::chrome())
            .when(frame.rounded(), |this| {
                this.rounded_l(chrome::corner_radius())
            })
            .child(
                Self::render_drag_strip("sidebar-strip", frame, cx)
                    .px_5()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Rusplay"),
            )
            .child(div().flex().flex_col().flex_1().min_h_0().child(hosts))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_0p5()
                    .p_2()
                    .border_t_1()
                    .border_color(theme::rule())
                    .children(hosting)
                    .child(
                        nav_row("nav-settings", self.page == Page::Settings)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_page(Page::Settings, cx);
                            }))
                            .child("Settings"),
                    ),
            )
    }

    #[cfg(any(target_os = "linux", windows))]
    fn render_hosting_row(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let (state, tone) = self.hosting.read(cx).summary();

        nav_row("nav-hosting", self.page == Page::Hosting)
            .on_click(cx.listener(|this, _, _, cx| this.open_page(Page::Hosting, cx)))
            .child(div().flex_1().child("Host this PC"))
            .child(state_text(state, tone))
    }

    fn render_page(&self) -> AnyElement {
        match (self.page, &self.settings) {
            (Page::Hosts, _) => self.hosts.clone().into_any_element(),
            #[cfg(any(target_os = "linux", windows))]
            (Page::Hosting, _) => self.hosting.clone().into_any_element(),
            (Page::Settings, Some(settings)) => settings.clone().into_any_element(),
            (Page::Settings, None) => div()
                .p_6()
                .text_color(theme::danger())
                .child("Settings could not be built from the current configuration.")
                .into_any_element(),
        }
    }

    fn render_browsing(&self, frame: Frame, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let controls = Self::render_window_controls(frame, window, cx);

        div()
            .flex()
            .size_full()
            .child(self.render_sidebar(frame, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .children(controls.map(|controls| {
                        Self::render_drag_strip("page-strip", frame, cx)
                            .justify_end()
                            .pr_1()
                            .child(controls)
                    }))
                    .child(div().flex_1().min_h_0().child(self.render_page())),
            )
            .into_any_element()
    }

    fn render_streaming(
        &self,
        stream: &ActiveStream,
        frame: Frame,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let settings = self.settings.clone().filter(|_| stream.settings_open);
        let bar = (!window.is_fullscreen()).then(|| {
            let content = if settings.is_some() {
                Self::render_stream_settings_bar(cx)
            } else {
                let notice = self
                    .notice
                    .as_ref()
                    .filter(|_| self.toast_hides(window, cx));

                stream
                    .view
                    .update(cx, |view, cx| view.render_header(notice, window, cx))
            };

            Self::render_drag_strip("stream-strip", frame, cx)
                .gap_2()
                .pl_4()
                .pr_1()
                .border_b_1()
                .border_color(theme::rule())
                .bg(theme::chrome())
                .when(frame.rounded(), |this| {
                    this.rounded_t(chrome::corner_radius())
                })
                .child(content)
                .children(Self::render_window_controls(frame, window, cx))
        });
        let content = settings.map_or_else(
            || stream.view.clone().into_any_element(),
            IntoElement::into_any_element,
        );

        div()
            .flex()
            .flex_col()
            .size_full()
            .children(bar)
            .child(div().flex_1().min_h_0().child(content))
            .into_any_element()
    }

    fn render_stream_settings_bar(cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_4()
            .child(
                div().occlude().child(
                    button(
                        "back-to-stream",
                        "Back to stream",
                        ButtonStyle::Secondary,
                        true,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.back_to_stream(window, cx);
                    })),
                ),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(theme::text_muted())
                    .child(STREAM_SETTINGS_NOTE),
            )
            .into_any_element()
    }

    fn toast_hides(&self, window: &Window, cx: &App) -> bool {
        self.stream.as_ref().is_some_and(|stream| {
            !stream.settings_open
                && (window.is_fullscreen() || !stream.view.read(cx).shows_details())
        })
    }

    fn render_toast(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.toast_hides(window, cx) {
            return None;
        }

        let (text, bar) = match self.notice.as_ref()? {
            Notice::Info(text) => (text.clone(), theme::text_faint()),
            Notice::Failure(text) => (text.clone(), theme::danger()),
        };
        let beside_picture = self
            .stream
            .as_ref()
            .is_some_and(|stream| !stream.settings_open);
        let width = if beside_picture {
            DETAILS_WIDTH - 2.0 * TOAST_MARGIN
        } else {
            TOAST_WIDTH
        };

        Some(
            div()
                .id("notice")
                .absolute()
                .right(px(TOAST_MARGIN))
                .bottom(px(TOAST_MARGIN))
                .w(px(width))
                .occlude()
                .flex()
                .items_start()
                .gap_3()
                .p_3()
                .rounded(theme::radius_panel())
                .border_1()
                .border_color(theme::rule_strong())
                .bg(theme::raised())
                .shadow(theme::floating_shadow())
                .text_sm()
                .child(
                    div()
                        .flex_none()
                        .w(px(TOAST_BAR))
                        .h(px(TOAST_BAR_HEIGHT))
                        .rounded_full()
                        .bg(bar),
                )
                .child(div().flex_1().min_w_0().child(text))
                .child(
                    div()
                        .id("dismiss-notice")
                        .flex_none()
                        .cursor_pointer()
                        .text_color(theme::text_muted())
                        .hover(|style| style.text_color(theme::text()))
                        .on_click(cx.listener(|this, _, _, cx| this.dismiss_notice(cx)))
                        .child("Dismiss"),
                ),
        )
    }
}

fn hosts_subscriptions(
    hosts: &Entity<HostsView>,
    window: &mut Window,
    cx: &mut Context<RusplayApp>,
) -> Vec<Subscription> {
    vec![
        cx.subscribe(hosts, |this, _, _: &HostOpened, cx| {
            this.open_page(Page::Hosts, cx);
        }),
        cx.subscribe(hosts, |this, _, event: &NoticeRaised, cx| {
            this.raise(event.0.clone(), cx);
        }),
        cx.subscribe_in(
            hosts,
            window,
            |this, _, event: &ConnectRequested, window, cx| {
                this.start_stream(event.clone(), window, cx);
            },
        ),
        cx.subscribe(hosts, |this, _, event: &ClientBitrateSaved, cx| {
            if let Some(settings) = &this.settings {
                settings.update(cx, |settings, cx| settings.note_client_bitrate(event.0, cx));
            }
            if let Some(stream) = &this.stream {
                stream
                    .view
                    .update(cx, |view, cx| view.apply_saved_bitrate(event.0, cx));
            }
        }),
    ]
}

fn settings_subscriptions(
    settings: &Entity<SettingsView>,
    cx: &mut Context<RusplayApp>,
) -> Vec<Subscription> {
    #[cfg_attr(not(any(target_os = "linux", windows)), expect(unused_mut))]
    let mut subscriptions = vec![
        cx.subscribe(settings, |this, _, event: &NoticeRaised, cx| {
            this.raise(event.0.clone(), cx);
        }),
        cx.subscribe(settings, |this, _, event: &ClientSettingsSaved, cx| {
            if let Some(stream) = &this.stream {
                stream.view.update(cx, |view, cx| {
                    view.apply_live(&event.previous, &event.saved, cx);
                });
            }
        }),
    ];

    #[cfg(any(target_os = "linux", windows))]
    subscriptions.push(
        cx.subscribe(settings, |this, _, _: &HostSettingsSaved, cx| {
            this.hosting.update(cx, HostPageView::apply_saved_settings);
        }),
    );

    subscriptions
}

#[cfg(any(target_os = "linux", windows))]
fn host_subscriptions(
    hosting: &Entity<HostPageView>,
    cx: &mut Context<RusplayApp>,
) -> Vec<Subscription> {
    vec![
        cx.subscribe(hosting, |this, _, event: &NoticeRaised, cx| {
            this.raise(event.0.clone(), cx);
        }),
        cx.subscribe(hosting, |this, _, event: &HostLaunchPreference, cx| {
            let HostLaunchPreference(enabled) = *event;
            if let Some(settings) = &this.settings {
                settings.update(cx, |settings, cx| {
                    settings.note_host_launch(enabled);
                    cx.notify();
                });
            }
        }),
    ]
}

impl Focusable for RusplayApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RusplayApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = Frame::of(window);
        let content = match &self.stream {
            Some(stream) => self.render_streaming(stream, frame, window, cx),
            None => self.render_browsing(frame, window, cx),
        };

        let body = div()
            .id("root")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &FocusNext, window, cx| {
                if !this.input_engaged(cx) {
                    window.focus_next(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusPrevious, window, cx| {
                if !this.input_engaged(cx) {
                    window.focus_prev(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleFullscreen, window, cx| {
                if !this.input_engaged(cx) {
                    window.toggle_fullscreen();
                }
            }))
            .on_action(cx.listener(|this, _: &Quit, _, cx| {
                if this.input_engaged(cx) {
                    return;
                }

                this.close(cx);
            }))
            .relative()
            .font_family(theme::FONT_FAMILY)
            .bg(theme::canvas())
            .text_color(theme::text())
            .child(content)
            .children(self.render_toast(window, cx));

        chrome::frame(window, body)
    }
}
