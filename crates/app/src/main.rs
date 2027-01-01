//! Rustyer desktop web browser (Stage 2: egui chrome + offscreen Servo viewport).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod chrome;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use chrome::{ChromeAction, ChromeSnapshot, ChromeState, DrawerTab};
use rustyer_config::{Settings, default_data_dir, default_db_path, parse_address_input};
use rustyer_engine::{Engine, EngineHost};
use rustyer_storage::{
    Bookmark, HistoryEntry, InMemoryStorage, SqliteStorage, StorageBackend, StorageResponse,
    StorageWorker,
};
use tracing::{info, warn};
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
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
    last_url: RefCell<Option<String>>,
    pending_address_sync: RefCell<Option<String>>,
}

impl EngineHost for AppHost {
    fn request_redraw(&self) {
        self.window.request_redraw();
    }

    fn on_url_changed(&self, url: &Url) {
        let url_str = url.to_string();
        let mode_tag = if self.private_mode { " [Private]" } else { "" };
        self.window.set_title(&format!("Rustyer{mode_tag} — {url}"));
        *self.last_url.borrow_mut() = Some(url_str.clone());
        *self.pending_address_sync.borrow_mut() = Some(url_str.clone());
        if !self.private_mode {
            self.storage.record_history(HistoryEntry {
                url: url_str,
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
            if !self.private_mode
                && let Some(url) = self.last_url.borrow().clone()
            {
                self.storage.update_history_title(url, title.to_owned());
            }
        }
    }

    fn on_load_status_changed(&self, _loading: bool) {
        self.window.request_redraw();
    }
}

struct RunningState {
    host: Rc<AppHost>,
    engine: Engine,
    egui_state: egui_winit::State,
    egui_painter: egui_glow::Painter,
    chrome: ChromeState,
    homepage: Url,
    settings: Settings,
    storage: Rc<StorageWorker>,
    private_mode: bool,
    cursor_pos: Cell<(f32, f32)>,
    modifiers: Cell<ModifiersState>,
}

impl RunningState {
    fn sync_storage_responses(&mut self) {
        for resp in self.storage.poll_responses() {
            match resp {
                StorageResponse::History(entries) => self.chrome.history = entries,
                StorageResponse::Bookmarks(bookmarks) => self.chrome.bookmarks = bookmarks,
            }
        }
        if let Some(url) = self.host.pending_address_sync.borrow_mut().take()
            && !self.chrome.wants_keyboard
        {
            self.chrome.set_address(&url);
        }
    }

    fn sync_active_tab_chrome(&mut self) {
        if let Some(url) = self.engine.active_url() {
            self.chrome.set_address(url.as_str());
            *self.host.last_url.borrow_mut() = Some(url.to_string());
            let mode_tag = if self.private_mode { " [Private]" } else { "" };
            let title = self
                .engine
                .active_title()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| url.to_string());
            self.host
                .window
                .set_title(&format!("{title} — Rustyer{mode_tag}"));
        }
    }

    fn viewport_local_pos(&self, window_x: f32, window_y: f32) -> Option<(f32, f32)> {
        let scale = self.host.window.scale_factor() as f32;
        let rect = self.chrome.viewport_rect_points;
        let left_px = rect.min.x * scale;
        let top_px = rect.min.y * scale;
        let right_px = rect.max.x * scale;
        let bottom_px = rect.max.y * scale;
        if window_x >= left_px
            && window_x <= right_px
            && window_y >= top_px
            && window_y <= bottom_px
        {
            Some((window_x - left_px, window_y - top_px))
        } else {
            None
        }
    }

    fn handle_chrome_actions(&mut self, actions: Vec<ChromeAction>) {
        for action in actions {
            match action {
                ChromeAction::Navigate(raw) => {
                    match parse_address_input(&raw, &self.settings.search_engine) {
                        Ok(url) => {
                            self.chrome.set_address(url.as_str());
                            self.engine.load(url);
                        }
                        Err(err) => {
                            self.chrome.address_error = Some(err.to_string());
                        }
                    }
                }
                ChromeAction::GoBack => {
                    self.engine.go_back();
                }
                ChromeAction::GoForward => {
                    self.engine.go_forward();
                }
                ChromeAction::Reload => {
                    self.engine.reload();
                }
                ChromeAction::Stop => {
                    self.engine.stop();
                }
                ChromeAction::NewTab => {
                    self.engine.new_tab(self.homepage.clone());
                    self.sync_active_tab_chrome();
                }
                ChromeAction::SwitchTab(idx) => {
                    self.engine.switch_to_tab(idx);
                    self.sync_active_tab_chrome();
                }
                ChromeAction::CloseTab(idx) => {
                    if self.engine.close_tab(idx) {
                        self.sync_active_tab_chrome();
                    }
                }
                ChromeAction::ToggleBookmark => {
                    if let Some(url) = self.engine.active_url() {
                        let url_str = url.to_string();
                        if self.chrome.is_bookmarked(&url_str) {
                            self.chrome.bookmarks.retain(|b| b.url != url_str);
                            if !self.private_mode {
                                self.storage.remove_bookmark(url_str);
                            }
                        } else {
                            let title = self
                                .engine
                                .active_title()
                                .filter(|t| !t.trim().is_empty())
                                .unwrap_or_else(|| url_str.clone());
                            let bm = Bookmark {
                                url: url_str,
                                title,
                                created_at_unix_ms: now_unix_ms(),
                            };
                            self.chrome.bookmarks.insert(0, bm.clone());
                            if !self.private_mode {
                                self.storage.add_bookmark(bm);
                            }
                        }
                    }
                }
                ChromeAction::RemoveBookmark(url) => {
                    self.chrome.bookmarks.retain(|b| b.url != url);
                    if !self.private_mode {
                        self.storage.remove_bookmark(url);
                    }
                }
                ChromeAction::RequestBookmarks => {
                    self.storage.request_bookmarks();
                }
                ChromeAction::RequestHistory => {
                    self.storage.request_history(200);
                }
                ChromeAction::ClearHistory => {
                    self.chrome.history.clear();
                    self.storage.clear_history();
                }
                ChromeAction::ToggleAdblock(enabled) => {
                    self.engine.set_adblock_enabled(enabled);
                    self.settings.adblock_enabled = enabled;
                    self.chrome.settings_draft.adblock_enabled = enabled;
                    if !self.private_mode {
                        self.storage.save_settings(self.settings.clone());
                    }
                }
                ChromeAction::AllowCurrentSite => {
                    if let Some(url) = self.engine.active_url()
                        && let Some(host) = url.host_str()
                    {
                        self.engine.allow_domain(host);
                        info!(domain = host, "Allowlisted site in blocker");
                    }
                }
                ChromeAction::SaveSettings(new_settings) => {
                    self.engine
                        .set_adblock_enabled(new_settings.adblock_enabled);
                    if let Ok(url) =
                        parse_address_input(&new_settings.homepage, &new_settings.search_engine)
                    {
                        self.homepage = url;
                    }
                    self.settings = new_settings.clone();
                    self.chrome.settings_draft = new_settings.clone();
                    if !self.private_mode {
                        self.storage.save_settings(new_settings);
                    }
                }
                ChromeAction::ResetZoom => {
                    self.engine.reset_zoom();
                }
            }
        }
    }

    fn render_frame(&mut self) {
        self.engine.make_current();
        self.engine.paint_active();
        self.sync_storage_responses();

        let tabs = self.engine.tabs();
        let active_tab = self.engine.active_tab_index();
        let active_url = self
            .engine
            .active_url()
            .map(|u| u.to_string())
            .unwrap_or_default();
        let mut viewport_blit = self.engine.render_viewport_callback();
        let raw_input = self.egui_state.take_egui_input(&self.host.window);
        let egui_ctx = self.egui_state.egui_ctx().clone();
        let mut actions = Vec::new();
        let full_output = egui_ctx.run_ui(raw_input, |ui| {
            let snapshot = ChromeSnapshot {
                tabs: &tabs,
                active_tab,
                active_url: &active_url,
                can_go_back: self.engine.can_go_back(),
                can_go_forward: self.engine.can_go_forward(),
                is_loading: self.engine.is_loading(),
                zoom: self.engine.page_zoom(),
                adblock_enabled: self.engine.is_adblock_enabled(),
                blocker_stats: self.engine.blocker_stats(),
                blocker_rule_count: self.engine.blocker_rule_count(),
                private_mode: self.private_mode,
                viewport_blit: viewport_blit.take(),
            };
            actions = chrome::render(ui, &mut self.chrome, snapshot);
        });

        self.egui_state
            .handle_platform_output(&self.host.window, full_output.platform_output);

        // Keep Servo's offscreen viewport matched to the CentralPanel pixel rect.
        let scale = self.host.window.scale_factor() as f32;
        let vp_w = (self.chrome.viewport_rect_points.width() * scale)
            .round()
            .max(1.0) as u32;
        let vp_h = (self.chrome.viewport_rect_points.height() * scale)
            .round()
            .max(1.0) as u32;
        self.engine.resize_viewport(PhysicalSize::new(vp_w, vp_h));

        let clipped_primitives =
            egui_ctx.tessellate(full_output.shapes, full_output.pixels_per_point);
        let win_size = self.host.window.inner_size();
        let screen_size_px = [win_size.width.max(1), win_size.height.max(1)];

        self.engine.prepare_window_for_rendering();
        let mut textures_delta = full_output.textures_delta;
        self.egui_painter.paint_and_update_textures(
            screen_size_px,
            full_output.pixels_per_point,
            &clipped_primitives,
            &mut textures_delta,
        );
        self.engine.present();

        if !actions.is_empty() {
            self.handle_chrome_actions(actions);
            self.host.window.request_redraw();
        }
    }
}

impl Drop for RunningState {
    fn drop(&mut self) {
        self.engine.make_current();
        self.egui_painter.destroy();
    }
}

struct InitialState {
    waker: EventLoopProxy<WakerEvent>,
    initial_url: Url,
    settings: Settings,
    storage: Rc<StorageWorker>,
    private_mode: bool,
}

enum AppState {
    Initial(Box<InitialState>),
    Running(Box<RunningState>),
}

impl ApplicationHandler<WakerEvent> for AppState {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let Self::Initial(init) = self {
            let InitialState {
                waker,
                initial_url,
                settings,
                storage,
                private_mode,
            } = init.as_ref();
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
                last_url: RefCell::new(Some(initial_url.to_string())),
                pending_address_sync: RefCell::new(None),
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

            let egui_ctx = egui::Context::default();
            chrome::apply_theme(&egui_ctx);
            let egui_state = egui_winit::State::new(
                egui_ctx,
                egui::ViewportId::ROOT,
                &host.window,
                Some(host.window.scale_factor() as f32),
                host.window.theme(),
                None,
            );
            let egui_painter = match egui_glow::Painter::new(engine.glow_context(), "", None, false)
            {
                Ok(p) => p,
                Err(err) => {
                    warn!(?err, "Failed to initialize egui_glow painter");
                    event_loop.exit();
                    return;
                }
            };

            // Preload bookmarks asynchronously so the star icon reflects saved state.
            storage.request_bookmarks();

            let chrome = ChromeState::new(initial_url.to_string(), settings.clone());
            *self = Self::Running(Box::new(RunningState {
                host,
                engine,
                egui_state,
                egui_painter,
                chrome,
                homepage: initial_url.clone(),
                settings: settings.clone(),
                storage: storage.clone(),
                private_mode: *private_mode,
                cursor_pos: Cell::new((0.0, 0.0)),
                modifiers: Cell::new(ModifiersState::empty()),
            }));
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: WakerEvent) {
        if let Self::Running(state) = self {
            state.engine.spin();
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let Self::Running(state) = self else {
            return;
        };

        state.engine.spin();

        let egui_resp = state.egui_state.on_window_event(&state.host.window, &event);
        if egui_resp.repaint {
            state.host.window.request_redraw();
        }

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => {
                state.render_frame();
            }
            WindowEvent::ModifiersChanged(new_mods) => {
                state.modifiers.set(new_mods.state());
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                state.engine.set_scale_factor(scale_factor as f32);
                state.host.window.request_redraw();
            }
            WindowEvent::Resized(new_size) => {
                state.engine.resize_window(new_size);
                state.host.window.request_redraw();
            }
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = (position.x as f32, position.y as f32);
                state.cursor_pos.set((x, y));
                if !state.chrome.pointer_over_chrome
                    && let Some((vx, vy)) = state.viewport_local_pos(x, y)
                {
                    state.engine.handle_mouse_move(vx, vy);
                }
            }
            WindowEvent::MouseInput {
                state: btn_state,
                button,
                ..
            } => {
                if btn_state == ElementState::Pressed {
                    match button {
                        MouseButton::Back => {
                            state.engine.go_back();
                            state.host.window.request_redraw();
                            return;
                        }
                        MouseButton::Forward => {
                            state.engine.go_forward();
                            state.host.window.request_redraw();
                            return;
                        }
                        _ => {}
                    }
                }
                if egui_resp.consumed || state.chrome.pointer_over_chrome {
                    return;
                }
                let (x, y) = state.cursor_pos.get();
                if let Some((vx, vy)) = state.viewport_local_pos(x, y) {
                    state.engine.handle_mouse_button(button, btn_state, vx, vy);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if egui_resp.consumed || state.chrome.pointer_over_chrome {
                    return;
                }
                let (x, y) = state.cursor_pos.get();
                if let Some((vx, vy)) = state.viewport_local_pos(x, y) {
                    state.engine.handle_wheel(delta, vx, vy);
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let mods = state.modifiers.get();
                if event.state == ElementState::Pressed
                    && handle_shortcut(&event.logical_key, mods, state, event_loop)
                {
                    state.host.window.request_redraw();
                    return;
                }
                if !egui_resp.consumed && !state.chrome.wants_keyboard {
                    state.engine.handle_keyboard_input(&event, mods);
                }
            }
            _ => {}
        }
    }
}

fn handle_shortcut(
    key: &Key,
    mods: ModifiersState,
    state: &mut RunningState,
    event_loop: &ActiveEventLoop,
) -> bool {
    if mods.alt_key() && !mods.control_key() {
        match key {
            Key::Named(NamedKey::ArrowLeft) => {
                state.engine.go_back();
                return true;
            }
            Key::Named(NamedKey::ArrowRight) => {
                state.engine.go_forward();
                return true;
            }
            _ => {}
        }
    }
    if mods.control_key() && !mods.alt_key() {
        match key {
            Key::Character(c) if c.eq_ignore_ascii_case("l") => {
                state.chrome.focus_address_bar = true;
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("h") => {
                let mut actions = Vec::new();
                state.chrome.toggle_drawer(DrawerTab::History, &mut actions);
                state.handle_chrome_actions(actions);
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("b") && mods.shift_key() => {
                let mut actions = Vec::new();
                state
                    .chrome
                    .toggle_drawer(DrawerTab::Bookmarks, &mut actions);
                state.handle_chrome_actions(actions);
                return true;
            }
            Key::Character(c) if c == "," => {
                let mut actions = Vec::new();
                state
                    .chrome
                    .toggle_drawer(DrawerTab::Settings, &mut actions);
                state.handle_chrome_actions(actions);
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("t") => {
                state.engine.new_tab(state.homepage.clone());
                state.sync_active_tab_chrome();
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("w") => {
                if !state.engine.close_active_tab() {
                    event_loop.exit();
                } else {
                    state.sync_active_tab_chrome();
                }
                return true;
            }
            Key::Named(NamedKey::Tab) => {
                if mods.shift_key() {
                    state.engine.prev_tab();
                } else {
                    state.engine.next_tab();
                }
                state.sync_active_tab_chrome();
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("b") => {
                state.handle_chrome_actions(vec![ChromeAction::ToggleBookmark]);
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("d") && mods.shift_key() => {
                let next = !state.engine.is_adblock_enabled();
                state.handle_chrome_actions(vec![ChromeAction::ToggleAdblock(next)]);
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("r") => {
                state.engine.reload();
                return true;
            }
            Key::Character(c) if c.eq_ignore_ascii_case("q") => {
                event_loop.exit();
                return true;
            }
            Key::Character(c) if c == "=" || c == "+" => {
                state.engine.adjust_zoom(0.1);
                return true;
            }
            Key::Character(c) if c == "-" => {
                state.engine.adjust_zoom(-0.1);
                return true;
            }
            Key::Character(c) if c == "0" => {
                state.engine.reset_zoom();
                return true;
            }
            _ => {}
        }
    }
    match key {
        Key::Named(NamedKey::F5) => {
            state.engine.reload();
            true
        }
        Key::Named(NamedKey::Escape) => {
            if state.chrome.blocker_popover_open {
                state.chrome.blocker_popover_open = false;
            } else {
                state.engine.stop();
            }
            true
        }
        _ => false,
    }
}

fn init_storage(private_mode_flag: bool) -> (Settings, Rc<StorageWorker>, bool) {
    if private_mode_flag {
        info!("Private mode enabled: using ephemeral in-memory storage (zero disk writes)");
        let store = InMemoryStorage::new();
        return (
            Settings::default(),
            Rc::new(StorageWorker::spawn(store)),
            true,
        );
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
            false,
        );
    }
    let db_path = default_db_path();
    match SqliteStorage::open(&db_path) {
        Ok(store) => {
            let settings = store.load_settings().unwrap_or_default();
            if settings.private_mode_default {
                info!("Private mode default enabled in settings; using ephemeral storage");
                return (
                    settings,
                    Rc::new(StorageWorker::spawn(InMemoryStorage::new())),
                    true,
                );
            }
            info!(
                ?db_path,
                adblock = settings.adblock_enabled,
                "Opened SQLite storage"
            );
            (settings, Rc::new(StorageWorker::spawn(store)), false)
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
                false,
            )
        }
    }
}

fn main() -> Result<()> {
    let private_mode_flag = std::env::args().any(|a| a == "--private");

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    rustyer_engine::init_crypto()?;

    let (settings, storage, private_mode) = init_storage(private_mode_flag);
    let raw_arg = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with("--"))
        .unwrap_or_else(|| settings.homepage.clone());
    let initial_url = parse_address_input(&raw_arg, &settings.search_engine)?;

    let event_loop = EventLoop::<WakerEvent>::with_user_event().build()?;
    let mut app = AppState::Initial(Box::new(InitialState {
        waker: event_loop.create_proxy(),
        initial_url,
        settings,
        storage,
        private_mode,
    }));
    event_loop.run_app(&mut app)?;
    Ok(())
}
