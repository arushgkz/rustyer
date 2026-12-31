//! Rustyer desktop web browser (v1 release).

use std::cell::Cell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rustyer_config::{Settings, default_data_dir, default_db_path, parse_address_input};
use rustyer_engine::{Engine, EngineHost};
use rustyer_storage::{
    Bookmark, HistoryEntry, InMemoryStorage, SqliteStorage, StorageBackend, StorageWorker,
};
use tracing::{info, warn};
use url::Url;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use winit::window::{Window, WindowId};

#[derive(Debug, Clone)]
struct WakerEvent;

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

struct AppHost {
    window: Window,
    storage: Rc<StorageWorker>,
    private_mode: bool,
}

impl EngineHost for AppHost {
    fn request_redraw(&self) {
        self.window.request_redraw();
    }

    fn on_url_changed(&self, url: &Url) {
        let mode_tag = if self.private_mode { " [Private]" } else { "" };
        self.window.set_title(&format!("Rustyer{mode_tag} — {url}"));
        if !self.private_mode {
            self.storage.record_history(HistoryEntry {
                url: url.to_string(),
                title: String::new(),
                visited_at_unix_ms: now_unix_ms(),
            });
        }
    }

    fn on_title_changed(&self, title: Option<&str>) {
        let mode_tag = if self.private_mode { " [Private]" } else { "" };
        if let Some(title) = title.filter(|t| !t.trim().is_empty()) {
            self.window
                .set_title(&format!("{title} — Rustyer{mode_tag}"));
        }
    }

    fn on_load_status_changed(&self, _loading: bool) {}
}

enum AppState {
    Initial {
        waker: EventLoopProxy<WakerEvent>,
        initial_url: Url,
        settings: Settings,
        storage: Rc<StorageWorker>,
        private_mode: bool,
    },
    Running {
        engine: Engine,
        homepage: Url,
        settings: Settings,
        storage: Rc<StorageWorker>,
        private_mode: bool,
        cursor_pos: Cell<(f32, f32)>,
        modifiers: Cell<ModifiersState>,
    },
}

impl ApplicationHandler<WakerEvent> for AppState {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let Self::Initial {
            waker,
            initial_url,
            settings,
            storage,
            private_mode,
        } = self
        {
            let display_handle = match event_loop.display_handle() {
                Ok(h) => h,
                Err(err) => {
                    warn!(?err, "Failed to get display handle");
                    event_loop.exit();
                    return;
                }
            };
            let title = if *private_mode {
                "Rustyer [Private]"
            } else {
                "Rustyer"
            };
            let attrs = Window::default_attributes()
                .with_title(title)
                .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 800.0));
            let window = match event_loop.create_window(attrs) {
                Ok(w) => w,
                Err(err) => {
                    warn!(?err, "Failed to create window");
                    event_loop.exit();
                    return;
                }
            };

            let host = Rc::new(AppHost {
                window,
                storage: storage.clone(),
                private_mode: *private_mode,
            });
            let window_handle = match host.window.window_handle() {
                Ok(h) => h,
                Err(err) => {
                    warn!(?err, "Failed to get window handle");
                    event_loop.exit();
                    return;
                }
            };
            let proxy = waker.clone();
            let engine = match Engine::new(
                display_handle,
                window_handle,
                &host.window,
                move || {
                    let _ = proxy.send_event(WakerEvent);
                },
                host.clone(),
                initial_url.clone(),
                *private_mode,
                settings.adblock_enabled,
            ) {
                Ok(e) => e,
                Err(err) => {
                    warn!(?err, "Failed to initialize Servo engine");
                    event_loop.exit();
                    return;
                }
            };

            *self = Self::Running {
                engine,
                homepage: initial_url.clone(),
                settings: settings.clone(),
                storage: storage.clone(),
                private_mode: *private_mode,
                cursor_pos: Cell::new((0.0, 0.0)),
                modifiers: Cell::new(ModifiersState::empty()),
            };
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: WakerEvent) {
        if let Self::Running { engine, .. } = self {
            engine.spin();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        if let Self::Running { engine, .. } = self {
            engine.spin();
        }

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => {
                if let Self::Running { engine, .. } = self {
                    engine.paint_and_present();
                }
            }
            WindowEvent::ModifiersChanged(new_mods) => {
                if let Self::Running { modifiers, .. } = self {
                    modifiers.set(new_mods.state());
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Self::Running {
                    engine, cursor_pos, ..
                } = self
                {
                    let (x, y) = (position.x as f32, position.y as f32);
                    cursor_pos.set((x, y));
                    engine.handle_mouse_move(x, y);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Self::Running {
                    engine, cursor_pos, ..
                } = self
                {
                    if state == ElementState::Pressed {
                        match button {
                            MouseButton::Back => {
                                engine.go_back();
                                return;
                            }
                            MouseButton::Forward => {
                                engine.go_forward();
                                return;
                            }
                            _ => {}
                        }
                    }
                    let (x, y) = cursor_pos.get();
                    engine.handle_mouse_button(button, state, x, y);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if let Self::Running {
                    engine, cursor_pos, ..
                } = self
                {
                    let (x, y) = cursor_pos.get();
                    engine.handle_wheel(delta, x, y);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if let Self::Running {
                    engine,
                    homepage,
                    settings,
                    storage,
                    private_mode,
                    modifiers,
                    ..
                } = self
                {
                    let mods = modifiers.get();
                    if event.state == ElementState::Pressed
                        && handle_shortcut(
                            &event.logical_key,
                            mods,
                            engine,
                            homepage,
                            settings,
                            storage,
                            *private_mode,
                            event_loop,
                        )
                    {
                        return;
                    }
                    engine.handle_keyboard_input(&event, mods);
                }
            }
            WindowEvent::Resized(new_size) => {
                if let Self::Running { engine, .. } = self {
                    engine.resize(new_size);
                }
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_shortcut(
    key: &Key,
    mods: ModifiersState,
    engine: &Engine,
    homepage: &Url,
    settings: &mut Settings,
    storage: &StorageWorker,
    private_mode: bool,
    event_loop: &ActiveEventLoop,
) -> bool {
    if mods.alt_key() && !mods.control_key() {
        match key {
            Key::Named(NamedKey::ArrowLeft) => {
                engine.go_back();
                return true;
            }
            Key::Named(NamedKey::ArrowRight) => {
                engine.go_forward();
                return true;
            }
            _ => {}
        }
    }
    if mods.control_key() && !mods.alt_key() {
        match key {
            Key::Character(c) if c.eq_ignore_ascii_case("t") => {
                engine.new_tab(homepage.clone());
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("w") => {
                if !engine.close_active_tab() {
                    event_loop.exit();
                }
                return true;
            }
            Key::Named(NamedKey::Tab) => {
                if mods.shift_key() {
                    engine.prev_tab();
                } else {
                    engine.next_tab();
                }
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("b") => {
                if !private_mode && let Some(url) = engine.active_url() {
                    let title = engine.active_title().unwrap_or_else(|| url.to_string());
                    storage.add_bookmark(Bookmark {
                        url: url.to_string(),
                        title,
                        created_at_unix_ms: now_unix_ms(),
                    });
                    info!(%url, "Bookmarked active tab");
                }
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("d") && mods.shift_key() => {
                let next = !engine.is_adblock_enabled();
                engine.set_adblock_enabled(next);
                settings.adblock_enabled = next;
                if !private_mode {
                    storage.save_settings(settings.clone());
                }
                let stats = engine.blocker_stats();
                info!(
                    enabled = next,
                    blocked = stats.blocked,
                    allowed = stats.allowed,
                    "Toggled ad/tracker blocker"
                );
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("r") => {
                engine.reload();
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("q") => {
                event_loop.exit();
                return true;
            }
            Key::Character(c) if c == "=" || c == "+" => {
                engine.adjust_zoom(0.1);
                return true;
            }
            Key::Character(c) if c == "-" => {
                engine.adjust_zoom(-0.1);
                return true;
            }
            Key::Character(c) if c == "0" => {
                engine.reset_zoom();
                return true;
            }
            _ => {}
        }
    }
    match key {
        Key::Named(NamedKey::F5) => {
            engine.reload();
            true
        }
        Key::Named(NamedKey::Escape) => {
            engine.stop();
            true
        }
        _ => false,
    }
}

fn init_storage(private_mode: bool) -> (Settings, Rc<StorageWorker>) {
    if private_mode {
        info!("Private mode enabled: using ephemeral in-memory storage (zero disk writes)");
        let store = InMemoryStorage::new();
        return (Settings::default(), Rc::new(StorageWorker::spawn(store)));
    }
    let data_dir = default_data_dir();
    if let Err(err) = std::fs::create_dir_all(&data_dir) {
        warn!(
            ?err,
            ?data_dir,
            "Could not create data dir; falling back to in-memory storage"
        );
        return (
            Settings::default(),
            Rc::new(StorageWorker::spawn(InMemoryStorage::new())),
        );
    }
    let db_path = default_db_path();
    match SqliteStorage::open(&db_path) {
        Ok(store) => {
            let settings = store.load_settings().unwrap_or_default();
            info!(
                ?db_path,
                adblock = settings.adblock_enabled,
                "Opened SQLite storage"
            );
            (settings, Rc::new(StorageWorker::spawn(store)))
        }
        Err(err) => {
            warn!(
                ?err,
                ?db_path,
                "Could not open SQLite DB; falling back to in-memory storage"
            );
            (
                Settings::default(),
                Rc::new(StorageWorker::spawn(InMemoryStorage::new())),
            )
        }
    }
}

fn main() -> Result<()> {
    let private_mode = std::env::args().any(|a| a == "--private");

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    rustyer_engine::init_crypto()?;

    let (settings, storage) = init_storage(private_mode);
    let raw_arg = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with("--"))
        .unwrap_or_else(|| settings.homepage.clone());
    let initial_url = parse_address_input(&raw_arg, &settings.search_engine)?;

    let event_loop = EventLoop::<WakerEvent>::with_user_event().build()?;
    let mut app = AppState::Initial {
        waker: event_loop.create_proxy(),
        initial_url,
        settings,
        storage,
        private_mode,
    };
    event_loop.run_app(&mut app)?;
    Ok(())
}
