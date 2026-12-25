use std::{
    env, fs,
    path::{Path, PathBuf},
};

use gpui::{
    AnyWindowHandle, Context, Decorations, Focusable, HeadlessAppContext, Pixels, Size,
    TestAppContext, Tiling, Window, WindowHandle, prelude::*, px, size,
};
use rusplay_config::{Config, ConfigEnvironment, ConfigRole, PeersConfig};
use tempfile::TempDir;

use crate::{
    WINDOW_HEIGHT, WINDOW_WIDTH,
    app::{self, RusplayApp},
    chrome::RESIZE_INSET,
    cli::Launch,
    host_page::HostPageView,
    hosts::HostsView,
    notice::Notice,
    settings::Section,
    stream::StreamView,
    theme, widgets,
};

const OUTPUT_VARIABLE: &str = "RUSPLAY_GALLERY_DIR";
const COMPACT_WIDTH: f32 = 860.0;
const COMPACT_HEIGHT: f32 = 620.0;
const WIDE_WIDTH: f32 = 1920.0;
const WIDE_HEIGHT: f32 = 1080.0;

type Stage = Box<dyn Fn(&mut RusplayApp, &mut Window, &mut Context<RusplayApp>)>;

struct Scene {
    name: String,
    size: Size<Pixels>,
    stage: Stage,
}

impl Scene {
    fn new(
        name: impl Into<String>,
        stage: impl Fn(&mut RusplayApp, &mut Window, &mut Context<RusplayApp>) + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            size: size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
            stage: Box::new(stage),
        }
    }

    fn sized(self, width: f32, height: f32) -> Self {
        Self {
            size: size(px(width), px(height)),
            ..self
        }
    }
}

fn hosts_scenes() -> Vec<Scene> {
    let listed = |app: &mut RusplayApp, _: &mut Window, cx: &mut Context<RusplayApp>| {
        app.stage_hosts(cx, HostsView::stage_list);
    };

    vec![
        Scene::new("hosts", listed),
        Scene::new("hosts-compact", listed).sized(COMPACT_WIDTH, COMPACT_HEIGHT),
        Scene::new("hosts-wide", listed).sized(WIDE_WIDTH, WIDE_HEIGHT),
        Scene::new("hosts-empty", |app, _, cx| {
            app.stage_hosts(cx, HostsView::stage_empty);
        }),
        Scene::new("hosts-add", |app, _, cx| {
            app.stage_hosts(cx, |hosts, cx| {
                hosts.stage_list(cx);
                hosts.stage_adding(cx);
            });
        }),
        Scene::new("hosts-overrides", |app, _, cx| {
            app.stage_hosts(cx, |hosts, cx| {
                hosts.stage_list(cx);
                hosts.stage_overrides(cx);
            });
        }),
        Scene::new("hosts-pair", |app, _, cx| {
            app.stage_hosts(cx, |hosts, cx| {
                hosts.stage_list(cx);
                hosts.stage_selection("studio-mini", cx);
                hosts.stage_pin(cx);
            });
        }),
        Scene::new("hosts-link-running", |app, _, cx| {
            app.stage_hosts(cx, |hosts, cx| {
                hosts.stage_list(cx);
                hosts.stage_link_running(cx);
            });
        }),
        Scene::new("hosts-link-result", |app, _, cx| {
            app.stage_hosts(cx, |hosts, cx| {
                hosts.stage_list(cx);
                hosts.stage_link_result(cx);
            });
            app.stage_notice(Notice::Failure(
                "Could not scan for hosts: no network interface is up".to_owned(),
            ));
        }),
    ]
}

fn hosting_scenes() -> Vec<Scene> {
    vec![
        Scene::new("hosting-stopped", |app, _, cx| {
            app.stage_hosting(cx, HostPageView::stage_paired);
        }),
        Scene::new("hosting-pairing", |app, _, cx| {
            app.stage_hosting(cx, |hosting, cx| {
                hosting.stage_paired(cx);
                hosting.stage_pairing(cx);
            });
            app.stage_notice(Notice::Info("Hosting on port 47800".to_owned()));
        }),
        Scene::new("hosting-streaming", |app, _, cx| {
            app.stage_hosting(cx, |hosting, cx| {
                hosting.stage_paired(cx);
                hosting.stage_streaming(cx);
            });
        }),
        Scene::new("hosting-compact", |app, _, cx| {
            app.stage_hosting(cx, |hosting, cx| {
                hosting.stage_paired(cx);
                hosting.stage_streaming(cx);
            });
        })
        .sized(COMPACT_WIDTH, COMPACT_HEIGHT),
    ]
}

fn section_scene(role: ConfigRole, section: Section) -> Scene {
    let role_name = match role {
        ConfigRole::Client => "client",
        ConfigRole::Host => "host",
    };
    let name = format!("settings-{role_name}-{}", section.title().to_lowercase());

    Scene::new(name, move |app, _, cx| {
        app.stage_settings(cx, |settings, cx| settings.stage_section(role, section, cx));
    })
}

fn settings_scenes() -> Vec<Scene> {
    let client = Section::ALL
        .into_iter()
        .filter(|section| *section != Section::Capture)
        .map(|section| section_scene(ConfigRole::Client, section));
    let host = Section::ALL
        .into_iter()
        .map(|section| section_scene(ConfigRole::Host, section));

    client
        .chain(host)
        .chain([
            Scene::new("settings-search", |app, _, cx| {
                app.stage_settings(cx, |settings, cx| {
                    settings.stage_section(ConfigRole::Client, Section::Video, cx);
                    settings.stage_search("bitrate", cx);
                });
            }),
            Scene::new("settings-dropdown", |app, _, cx| {
                app.stage_settings(cx, |settings, cx| {
                    settings.stage_section(ConfigRole::Client, Section::Video, cx);
                    settings.stage_open_choice("video.decoder.backend", cx);
                });
            }),
            Scene::new("settings-invalid", |app, _, cx| {
                app.stage_settings(cx, |settings, cx| {
                    settings.stage_section(ConfigRole::Client, Section::Audio, cx);
                    settings.stage_invalid("audio.opus.bitrate_kbps", "loud", cx);
                });
            }),
            Scene::new("settings-compact", |app, _, cx| {
                app.stage_settings(cx, |settings, cx| {
                    settings.stage_section(ConfigRole::Client, Section::Video, cx);
                });
            })
            .sized(COMPACT_WIDTH, COMPACT_HEIGHT),
        ])
        .collect()
}

fn stream_scenes() -> Vec<Scene> {
    vec![
        Scene::new("stream-connecting", |app, window, cx| {
            app.stage_stream(window, cx, |_, _| {});
        }),
        Scene::new("stream", |app, window, cx| {
            app.stage_stream(window, cx, StreamView::stage_streaming);
        }),
        Scene::new("stream-engaged", |app, window, cx| {
            app.stage_stream(window, cx, |stream, cx| {
                stream.stage_streaming(cx);
                stream.stage_engaged(cx);
            });
        }),
        Scene::new("stream-controls", |app, window, cx| {
            app.stage_stream(window, cx, |stream, cx| {
                stream.stage_streaming(cx);
                stream.stage_controls_open(cx);
            });
            app.stage_notice(Notice::Failure(
                "The host refused 3840\u{00d7}2160: the encoder cannot open that size".to_owned(),
            ));
        }),
        Scene::new("stream-compact", |app, window, cx| {
            app.stage_stream(window, cx, StreamView::stage_streaming);
        })
        .sized(COMPACT_WIDTH, COMPACT_HEIGHT),
        Scene::new("stream-settings", |app, window, cx| {
            app.stage_stream(window, cx, StreamView::stage_streaming);
            app.stage_settings(cx, |settings, cx| {
                settings.stage_section(ConfigRole::Client, Section::Video, cx);
            });
            app.stage_stream_settings(cx);
        }),
    ]
}

fn scenes() -> Vec<Scene> {
    let mut scenes = hosts_scenes();

    scenes.extend(hosting_scenes());
    scenes.extend(settings_scenes());
    scenes.extend(stream_scenes());
    scenes
}

struct Installation {
    environment: ConfigEnvironment,
    _directory: TempDir,
}

impl Installation {
    fn new() -> Self {
        let directory = TempDir::new().unwrap();
        let root = directory.path();
        let config = Config {
            peers: PeersConfig {
                client_file: Some(root.join("client-book")),
                host_file: Some(root.join("host-book")),
                ..PeersConfig::default()
            },
            ..Config::default()
        };

        fs::create_dir(root.join("rusplay")).unwrap();

        for name in ["client.toml", "host.toml"] {
            config.save(&root.join("rusplay").join(name)).unwrap();
        }

        Self {
            environment: ConfigEnvironment::rooted_at(root.to_owned()),
            _directory: directory,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Drawing {
    LayoutOnly,
    Pixels,
}

struct Studio {
    cx: HeadlessAppContext,
    _installation: Installation,
    window: WindowHandle<RusplayApp>,
}

impl Studio {
    fn open(scene: &Scene, drawing: Drawing) -> Self {
        let installation = Installation::new();
        let environment = installation.environment.clone();

        let mut cx = HeadlessAppContext::with_platform(
            gpui_platform::current_platform(true).text_system(),
            std::sync::Arc::new(()),
            move || match drawing {
                Drawing::LayoutOnly => Ok(None),
                Drawing::Pixels => gpui_platform::current_headless_renderer(),
            },
        );

        cx.update(|cx| {
            theme::load_fonts(cx);
            app::bind_keys(cx);
            widgets::text_field::bind_keys(cx);
        });

        let inset = px(RESIZE_INSET * 2.0);
        let outer = size(scene.size.width + inset, scene.size.height + inset);
        let window = cx
            .open_window(outer, |window, cx| {
                let view = cx.new(|cx| RusplayApp::new(environment, Launch::default(), window, cx));

                window.focus(&view.focus_handle(cx), cx);
                view
            })
            .unwrap();

        let mut studio = Self {
            cx,
            _installation: installation,
            window,
        };

        studio.decorate();
        studio.stage(scene);
        studio
    }

    fn handle(&self) -> AnyWindowHandle {
        self.window.into()
    }

    fn decorate(&self) {
        let mut simulator = TestAppContext::single();

        simulator.app = std::rc::Rc::clone(&self.cx.app);
        simulator.simulate_window_decorations_change(
            self.handle(),
            Decorations::Client {
                tiling: Tiling::default(),
            },
        );
    }

    fn stage(&mut self, scene: &Scene) {
        let handle = self.handle();

        self.cx
            .update_window(handle, |view, window, cx| {
                let view = view.downcast::<RusplayApp>().unwrap();

                view.update(cx, |app, cx| (scene.stage)(app, window, cx));
                window.refresh();
            })
            .unwrap();
        self.cx
            .update_window(handle, |_, window, _| window.refresh())
            .unwrap();
    }

    fn capture(&mut self, path: &Path) {
        let handle = self.handle();

        self.cx
            .capture_screenshot(handle)
            .unwrap()
            .save(path)
            .unwrap();
    }
}

fn output_directory() -> PathBuf {
    env::var_os(OUTPUT_VARIABLE).map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/gallery"),
        PathBuf::from,
    )
}

#[test]
fn every_scene_draws() {
    for scene in scenes() {
        Studio::open(&scene, Drawing::LayoutOnly);
    }
}

#[test]
#[ignore = "writes a picture of every scene, run through cargo xtask gallery"]
fn capture_every_scene() {
    let directory = output_directory();

    fs::create_dir_all(&directory).unwrap();

    for scene in scenes() {
        let path = directory.join(format!("{}.png", scene.name));

        Studio::open(&scene, Drawing::Pixels).capture(&path);
        println!("{}", path.display());
    }
}
