//! Servo embedding wrapper.
//!
//! This is the **only** crate in the Rustyer workspace allowed to depend on `servo`,
//! keeping engine upgrades and API churn contained to a single boundary.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use euclid::Scale;
use euclid::default::{Point2D, Rect, Size2D};
use rustyer_blocker::{BlockDecision, BlockerStats, RequestBlocker};
use servo::{
    Code, CreateNewWebViewRequest, EventLoopWaker, InputEvent, Key, KeyState, KeyboardEvent,
    LoadStatus, Location, Modifiers, MouseButton, MouseButtonAction, MouseButtonEvent,
    MouseMoveEvent, NamedKey, OffscreenRenderingContext, PermissionRequest, RenderingContext,
    Servo, ServoBuilder, UserContentManager, UserScript, WebResourceLoad, WebResourceResponse,
    WebView, WebViewBuilder, WebViewDelegate, WheelDelta, WheelEvent, WheelMode,
    WindowRenderingContext,
};
use thiserror::Error;
use tracing::info;
use url::Url;
use winit::dpi::PhysicalSize;
use winit::event::MouseScrollDelta;
use winit::raw_window_handle::{DisplayHandle, WindowHandle};
use winit::window::Window;

/// Errors returned by the Servo engine wrapper.
#[derive(Debug, Error)]
pub enum EngineError {
    #[error("failed to initialize TLS crypto provider")]
    CryptoInit,
    #[error("failed to create rendering context: {0}")]
    RenderingContext(String),
}

/// Snapshot of a tab's display metadata for the browser UI chrome.
#[derive(Debug, Clone)]
pub struct TabInfo {
    pub title: String,
    pub url: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

/// A pending per-origin permission prompt waiting for user input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionPrompt {
    pub id: u64,
    pub origin: String,
    pub feature: String,
}

/// Callback type that blits the offscreen Servo viewport into the parent GL framebuffer.
///
/// The rectangle argument is `[x, y, width, height]` in OpenGL bottom-left pixel coordinates.
pub type ViewportBlitCallback = Box<dyn Fn(&glow::Context, [i32; 4]) + Send + Sync>;

/// Installs the default `rustls` crypto provider.
///
/// TLS certificate verification is never disabled anywhere in Rustyer.
pub fn init_crypto() -> Result<(), EngineError> {
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| EngineError::CryptoInit)
}

/// Callback interface used by `Engine` to notify the UI shell of page events.
pub trait EngineHost {
    fn request_redraw(&self);
    fn on_url_changed(&self, url: &Url);
    fn on_title_changed(&self, title: Option<&str>);
    fn on_load_status_changed(&self, loading: bool);
}

#[derive(Default)]
struct PermissionState {
    next_id: u64,
    pending: VecDeque<(PermissionPrompt, PermissionRequest)>,
    remembered: HashMap<(String, String), bool>,
}

struct TabStore {
    webviews: RefCell<Vec<WebView>>,
    active_index: Cell<usize>,
}

impl TabStore {
    fn active(&self) -> Option<WebView> {
        let views = self.webviews.borrow();
        let idx = self.active_index.get();
        views.get(idx).cloned().or_else(|| views.last().cloned())
    }

    fn activate(&self, index: usize) {
        let views = self.webviews.borrow();
        if views.is_empty() || index >= views.len() {
            return;
        }
        let prev = self.active_index.get();
        if let Some(old) = views.get(prev)
            && prev != index
        {
            old.hide();
            old.set_throttled(true);
        }
        self.active_index.set(index);
        if let Some(next) = views.get(index) {
            next.set_throttled(false);
            next.show();
        }
    }
}

/// Site-scoped layout fix for Google Search on Servo 0.6.0.
///
/// Google Search's sticky left logo column can overlap the main results column
/// in Servo 0.6.0. Guarded strictly to `google.*/search*` so no other site is affected.
const GOOGLE_SEARCH_FIX_SCRIPT: &str = r#"(function () {
  if (!/(^|\.)google\.[a-z.]+$/i.test(location.hostname) || !location.pathname.startsWith('/search')) {
    return;
  }
  function apply() {
    if (document.getElementById('rustyer-google-fix')) return;
    var style = document.createElement('style');
    style.id = 'rustyer-google-fix';
    style.textContent = [
      'body { padding-left: 96px !important; box-sizing: border-box !important; }',
      '#searchform, #top_nav, #hdtb, #appbar, #rcnt, #center_col, #botstuff, #foot {',
      '  margin-left: 0 !important;',
      '  padding-left: 8px !important;',
      '}',
      'header#gb, div[role="banner"] { left: 0 !important; }'
    ].join('\n');
    (document.head || document.documentElement).appendChild(style);
  }
  if (document.head || document.documentElement) apply();
  document.addEventListener('DOMContentLoaded', apply);
})();"#;

struct Delegate<H: EngineHost> {
    host: Rc<H>,
    offscreen_context: Rc<OffscreenRenderingContext>,
    tabs: Rc<TabStore>,
    blocker: Rc<RefCell<RequestBlocker>>,
    permissions: Rc<RefCell<PermissionState>>,
    user_content_manager: Rc<UserContentManager>,
    private_mode: bool,
    scale_factor: f32,
}

impl<H: EngineHost + 'static> WebViewDelegate for Delegate<H> {
    fn notify_new_frame_ready(&self, _webview: WebView) {
        self.host.request_redraw();
    }

    fn notify_url_changed(&self, webview: WebView, url: Url) {
        if !self.private_mode {
            info!(%url, "URL changed");
        }
        if self.tabs.active().is_some_and(|w| w.id() == webview.id()) {
            self.host.on_url_changed(&url);
        }
        self.host.request_redraw();
    }

    fn notify_page_title_changed(&self, webview: WebView, title: Option<String>) {
        if self.tabs.active().is_some_and(|w| w.id() == webview.id()) {
            self.host.on_title_changed(title.as_deref());
        }
        self.host.request_redraw();
    }

    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
        if self.tabs.active().is_some_and(|w| w.id() == webview.id()) {
            let loading = !matches!(status, LoadStatus::Complete);
            self.host.on_load_status_changed(loading);
        }
        self.host.request_redraw();
    }

    fn request_create_new(&self, _parent_webview: WebView, request: CreateNewWebViewRequest) {
        let delegate = Rc::new(Delegate {
            host: self.host.clone(),
            offscreen_context: self.offscreen_context.clone(),
            tabs: self.tabs.clone(),
            blocker: self.blocker.clone(),
            permissions: self.permissions.clone(),
            user_content_manager: self.user_content_manager.clone(),
            private_mode: self.private_mode,
            scale_factor: self.scale_factor,
        });
        let webview = request
            .builder(self.offscreen_context.clone())
            .hidpi_scale_factor(Scale::new(self.scale_factor))
            .user_content_manager(self.user_content_manager.clone())
            .delegate(delegate)
            .build();
        let new_idx = {
            let mut views = self.tabs.webviews.borrow_mut();
            views.push(webview);
            views.len() - 1
        };
        self.tabs.activate(new_idx);
        self.host.request_redraw();
    }

    fn load_web_resource(&self, webview: WebView, load: WebResourceLoad) {
        let url = load.request().url.clone();
        let source_url = webview.url().unwrap_or_else(|| url.clone());
        let decision = self
            .blocker
            .borrow_mut()
            .check_request(&url, &source_url, "other");
        if decision == BlockDecision::Block {
            if !self.private_mode {
                info!(%url, "Blocked request");
            }
            load.intercept(WebResourceResponse::new(url)).cancel();
        }
        // Dropping `load` without intercepting sends `DoNotIntercept`.
    }

    fn request_permission(&self, webview: WebView, request: PermissionRequest) {
        let origin = webview
            .url()
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_else(|| "unknown".to_owned());
        let feature = format!("{:?}", request.feature());
        let mut perms = self.permissions.borrow_mut();
        if let Some(&allowed) = perms.remembered.get(&(origin.clone(), feature.clone())) {
            if allowed {
                request.allow();
            } else {
                request.deny();
            }
            return;
        }
        perms.next_id += 1;
        let prompt = PermissionPrompt {
            id: perms.next_id,
            origin,
            feature,
        };
        perms.pending.push_back((prompt, request));
        drop(perms);
        self.host.request_redraw();
    }
}

struct FnWaker<F>(F);

impl<F> EventLoopWaker for FnWaker<F>
where
    F: Fn() + Send + Sync + Clone + 'static,
{
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(Self(self.0.clone()))
    }

    fn wake(&self) {
        (self.0)();
    }
}

/// Owns the Servo instance, window rendering surface, offscreen WebView surface, and open tabs.
pub struct Engine {
    servo: Servo,
    window_context: Rc<WindowRenderingContext>,
    offscreen_context: Rc<OffscreenRenderingContext>,
    tabs: Rc<TabStore>,
    blocker: Rc<RefCell<RequestBlocker>>,
    permissions: Rc<RefCell<PermissionState>>,
    user_content_manager: Rc<UserContentManager>,
    delegate_factory: Rc<dyn Fn() -> Rc<dyn WebViewDelegate>>,
    scale_factor: f32,
}

impl Engine {
    /// Creates a Servo engine attached to the given window and navigates to `initial_url`.
    #[allow(clippy::too_many_arguments)]
    pub fn new<H, F>(
        display_handle: DisplayHandle<'_>,
        window_handle: WindowHandle<'_>,
        window: &Window,
        wake_fn: F,
        host: Rc<H>,
        initial_url: Url,
        private_mode: bool,
        adblock_enabled: bool,
    ) -> Result<Self, EngineError>
    where
        H: EngineHost + 'static,
        F: Fn() + Send + Sync + Clone + 'static,
    {
        let initial_size = sanitize_size(window.inner_size());
        let window_context = Rc::new(
            WindowRenderingContext::new(display_handle, window_handle, initial_size)
                .map_err(|err| EngineError::RenderingContext(format!("{err:?}")))?,
        );
        let _ = window_context.make_current();
        let offscreen_context = Rc::new(window_context.offscreen_context(initial_size));

        let servo = ServoBuilder::default()
            .event_loop_waker(Box::new(FnWaker(wake_fn)))
            .build();
        // Do not call `servo.setup_logging()` here: `rustyer-app` installs
        // `tracing_subscriber` as the global logger, so `env_logger::init()`
        // inside Servo would panic with `SetLoggerError`.

        let tabs = Rc::new(TabStore {
            webviews: RefCell::new(Vec::new()),
            active_index: Cell::new(0),
        });
        let blocker = Rc::new(RefCell::new(RequestBlocker::with_default_rules(
            adblock_enabled,
        )));
        let permissions = Rc::new(RefCell::new(PermissionState::default()));
        let user_content_manager = Rc::new(UserContentManager::new(&servo));
        user_content_manager.add_script(Rc::new(UserScript::new(
            GOOGLE_SEARCH_FIX_SCRIPT.to_owned(),
            None,
        )));
        let scale_factor = window.scale_factor() as f32;

        let make_delegate: Rc<dyn Fn() -> Rc<dyn WebViewDelegate>> = {
            let host = host.clone();
            let offscreen_context = offscreen_context.clone();
            let tabs = tabs.clone();
            let blocker = blocker.clone();
            let permissions = permissions.clone();
            let user_content_manager = user_content_manager.clone();
            Rc::new(move || {
                Rc::new(Delegate {
                    host: host.clone(),
                    offscreen_context: offscreen_context.clone(),
                    tabs: tabs.clone(),
                    blocker: blocker.clone(),
                    permissions: permissions.clone(),
                    user_content_manager: user_content_manager.clone(),
                    private_mode,
                    scale_factor,
                })
            })
        };

        let webview = WebViewBuilder::new(&servo, offscreen_context.clone())
            .url(initial_url)
            .hidpi_scale_factor(Scale::new(scale_factor))
            .user_content_manager(user_content_manager.clone())
            .delegate(make_delegate())
            .build();
        tabs.webviews.borrow_mut().push(webview);

        Ok(Self {
            servo,
            window_context,
            offscreen_context,
            tabs,
            blocker,
            permissions,
            user_content_manager,
            delegate_factory: make_delegate,
            scale_factor,
        })
    }

    /// Returns the next pending permission prompt for the UI chrome, if any.
    pub fn pending_permission(&self) -> Option<PermissionPrompt> {
        self.permissions
            .borrow()
            .pending
            .front()
            .map(|(prompt, _)| prompt.clone())
    }

    /// Resolves a pending permission prompt by ID, optionally remembering the choice per origin.
    pub fn resolve_permission(&self, id: u64, allow: bool, remember: bool) {
        let mut perms = self.permissions.borrow_mut();
        if let Some(pos) = perms.pending.iter().position(|(p, _)| p.id == id)
            && let Some((prompt, request)) = perms.pending.remove(pos)
        {
            if remember {
                perms
                    .remembered
                    .insert((prompt.origin, prompt.feature), allow);
            }
            if allow {
                request.allow();
            } else {
                request.deny();
            }
        }
    }

    /// Returns the shared `glow::Context` used by Servo and `egui_glow`.
    pub fn glow_context(&self) -> Arc<glow::Context> {
        self.window_context.glow_gl_api()
    }

    /// Makes the window OpenGL context current on the calling thread.
    pub fn make_current(&self) {
        let _ = self.window_context.make_current();
    }

    /// Binds the main window framebuffer before `egui_glow` draws chrome.
    pub fn prepare_window_for_rendering(&self) {
        self.window_context.prepare_for_rendering();
    }

    /// Swaps the window buffers after Servo and `egui_glow` have rendered.
    pub fn present(&self) {
        self.window_context.present();
    }

    /// Enables or disables request blocking for all tabs.
    pub fn set_adblock_enabled(&self, enabled: bool) {
        self.blocker.borrow_mut().set_enabled(enabled);
    }

    /// Returns whether request blocking is currently enabled.
    pub fn is_adblock_enabled(&self) -> bool {
        self.blocker.borrow().is_enabled()
    }

    /// Adds a domain to the blocker's allowlist.
    pub fn allow_domain(&self, domain: &str) {
        self.blocker.borrow_mut().allow_domain(domain);
    }

    /// Returns the total number of loaded blocker rules.
    pub fn blocker_rule_count(&self) -> usize {
        self.blocker.borrow().rule_count()
    }

    /// Returns local-only request blocker counters.
    pub fn blocker_stats(&self) -> BlockerStats {
        self.blocker.borrow().stats()
    }

    /// Processes pending Servo internal tasks (networking, layout, script, input).
    pub fn spin(&self) {
        self.servo.spin_event_loop();
    }

    /// Paints the active WebView into the offscreen framebuffer.
    pub fn paint_active(&self) {
        if let Some(webview) = self.tabs.active() {
            webview.paint();
        }
    }

    /// Paints the active WebView and presents the window frame directly (no UI chrome).
    pub fn paint_and_present(&self) {
        self.paint_active();
        self.present();
    }

    /// Returns a GPU blit callback that copies the offscreen Servo viewport into the window.
    pub fn render_viewport_callback(&self) -> Option<ViewportBlitCallback> {
        let cb = self.offscreen_context.render_to_parent_callback()?;
        Some(Box::new(move |gl, [x, y, width, height]| {
            cb(
                gl,
                Rect::new(Point2D::new(x, y), Size2D::new(width, height)),
            );
        }))
    }

    /// Resizes the OS window's backing OpenGL surface.
    pub fn resize_window(&self, size: PhysicalSize<u32>) {
        if size.width > 0 && size.height > 0 {
            self.window_context.resize(size);
        }
    }

    /// Resizes the offscreen web content viewport shared by all tabs.
    pub fn resize_viewport(&self, size: PhysicalSize<u32>) {
        let size = sanitize_size(size);
        if self.offscreen_context.size() == size {
            return;
        }
        if let Some(webview) = self.tabs.active() {
            webview.resize(size);
        }
    }

    /// Resizes both window surface and viewport (legacy single-surface helper).
    pub fn resize(&self, size: PhysicalSize<u32>) {
        self.resize_window(size);
        self.resize_viewport(size);
    }

    /// Returns the current pixel dimensions of the web content viewport.
    pub fn viewport_size(&self) -> PhysicalSize<u32> {
        self.offscreen_context.size()
    }

    /// Updates the HiDPI scale factor for all open WebViews.
    pub fn set_scale_factor(&mut self, scale_factor: f32) {
        self.scale_factor = scale_factor;
        for webview in self.tabs.webviews.borrow().iter() {
            webview.set_hidpi_scale_factor(Scale::new(scale_factor));
        }
    }

    /// Opens a new tab navigated to `url` and switches focus to it.
    pub fn new_tab(&self, url: Url) {
        let webview = WebViewBuilder::new(&self.servo, self.offscreen_context.clone())
            .url(url)
            .hidpi_scale_factor(Scale::new(self.scale_factor))
            .user_content_manager(self.user_content_manager.clone())
            .delegate((self.delegate_factory)())
            .build();
        let new_idx = {
            let mut views = self.tabs.webviews.borrow_mut();
            views.push(webview);
            views.len() - 1
        };
        self.tabs.activate(new_idx);
    }

    /// Switches to the tab at `index`.
    pub fn switch_to_tab(&self, index: usize) {
        self.tabs.activate(index);
    }

    /// Closes the tab at `index`. Returns `false` if it was the last remaining tab.
    pub fn close_tab(&self, index: usize) -> bool {
        let mut views = self.tabs.webviews.borrow_mut();
        if views.len() <= 1 || index >= views.len() {
            return false;
        }
        let active = self.tabs.active_index.get().min(views.len() - 1);
        views.remove(index);
        let next_idx = if index < active {
            active - 1
        } else {
            active.min(views.len() - 1)
        };
        drop(views);
        self.tabs.active_index.set(usize::MAX);
        self.tabs.activate(next_idx);
        true
    }

    /// Closes the active tab. Returns `false` if it was the last remaining tab.
    pub fn close_active_tab(&self) -> bool {
        let idx = self.tabs.active_index.get();
        self.close_tab(idx)
    }

    /// Closes every tab except `keep_index` and activates the kept tab.
    pub fn close_other_tabs(&self, keep_index: usize) {
        let mut views = self.tabs.webviews.borrow_mut();
        if views.len() <= 1 || keep_index >= views.len() {
            return;
        }
        let kept = views.remove(keep_index);
        views.clear();
        views.push(kept);
        drop(views);
        self.tabs.active_index.set(usize::MAX);
        self.tabs.activate(0);
    }

    /// Duplicates the tab at `index` into a new active tab.
    pub fn duplicate_tab(&self, index: usize) {
        let url = self.tabs.webviews.borrow().get(index).and_then(|w| w.url());
        if let Some(url) = url {
            self.new_tab(url);
        }
    }

    /// Returns the URL string of every open tab (used for session restore).
    pub fn tab_urls(&self) -> Vec<String> {
        self.tabs
            .webviews
            .borrow()
            .iter()
            .filter_map(|w| w.url().map(|u| u.to_string()))
            .collect()
    }

    /// Switches to the next open tab (wrapping around).
    pub fn next_tab(&self) {
        let len = self.tabs.webviews.borrow().len();
        if len > 1 {
            let next = (self.tabs.active_index.get() + 1) % len;
            self.tabs.activate(next);
        }
    }

    /// Switches to the previous open tab (wrapping around).
    pub fn prev_tab(&self) {
        let len = self.tabs.webviews.borrow().len();
        if len > 1 {
            let prev = (self.tabs.active_index.get() + len - 1) % len;
            self.tabs.activate(prev);
        }
    }

    /// Returns metadata snapshots for all open tabs.
    pub fn tabs(&self) -> Vec<TabInfo> {
        self.tabs
            .webviews
            .borrow()
            .iter()
            .map(|webview| {
                let url = webview.url().map(|u| u.to_string()).unwrap_or_default();
                let title = webview
                    .page_title()
                    .filter(|t| !t.trim().is_empty())
                    .unwrap_or_else(|| {
                        if url.is_empty() {
                            "New Tab".to_owned()
                        } else {
                            url.clone()
                        }
                    });
                TabInfo {
                    title,
                    url,
                    loading: !matches!(webview.load_status(), LoadStatus::Complete),
                    can_go_back: webview.can_go_back(),
                    can_go_forward: webview.can_go_forward(),
                }
            })
            .collect()
    }

    /// Returns the number of open tabs.
    pub fn tab_count(&self) -> usize {
        self.tabs.webviews.borrow().len()
    }

    /// Returns the 0-based index of the active tab.
    pub fn active_tab_index(&self) -> usize {
        self.tabs.active_index.get()
    }

    /// Returns the active tab's page title, if available.
    pub fn active_title(&self) -> Option<String> {
        self.tabs.active().and_then(|w| w.page_title())
    }

    /// Returns the active tab's current URL, if available.
    pub fn active_url(&self) -> Option<Url> {
        self.tabs.active().and_then(|w| w.url())
    }

    /// Returns whether the active tab can navigate back.
    pub fn can_go_back(&self) -> bool {
        self.tabs.active().is_some_and(|w| w.can_go_back())
    }

    /// Returns whether the active tab can navigate forward.
    pub fn can_go_forward(&self) -> bool {
        self.tabs.active().is_some_and(|w| w.can_go_forward())
    }

    /// Returns whether the active tab is currently loading.
    pub fn is_loading(&self) -> bool {
        self.tabs
            .active()
            .is_some_and(|w| !matches!(w.load_status(), LoadStatus::Complete))
    }

    /// Returns the active tab's current zoom factor.
    pub fn page_zoom(&self) -> f32 {
        self.tabs.active().map_or(1.0, |w| w.page_zoom())
    }

    /// Forwards a mouse wheel scroll event to the active WebView.
    pub fn handle_wheel(&self, delta: MouseScrollDelta, cursor_x: f32, cursor_y: f32) {
        if let Some(webview) = self.tabs.active() {
            let (delta_x, delta_y, mode) = match delta {
                MouseScrollDelta::LineDelta(dx, dy) => {
                    ((dx * 76.0) as f64, (dy * 76.0) as f64, WheelMode::DeltaLine)
                }
                MouseScrollDelta::PixelDelta(pos) => (pos.x, pos.y, WheelMode::DeltaPixel),
            };
            let point = servo::DevicePoint::new(cursor_x, cursor_y);
            webview.notify_input_event(InputEvent::Wheel(WheelEvent::new(
                WheelDelta {
                    x: delta_x,
                    y: delta_y,
                    z: 0.0,
                    mode,
                },
                point.into(),
            )));
        }
    }

    /// Forwards a pointer move event to the active WebView.
    pub fn handle_mouse_move(&self, x: f32, y: f32) {
        if let Some(webview) = self.tabs.active() {
            let point = servo::DevicePoint::new(x, y);
            webview.notify_input_event(InputEvent::MouseMove(MouseMoveEvent::new(point.into())));
        }
    }

    /// Forwards a mouse button press/release event to the active WebView.
    pub fn handle_mouse_button(
        &self,
        button: winit::event::MouseButton,
        state: winit::event::ElementState,
        x: f32,
        y: f32,
    ) {
        if let Some(webview) = self.tabs.active() {
            let action = match state {
                winit::event::ElementState::Pressed => MouseButtonAction::Down,
                winit::event::ElementState::Released => MouseButtonAction::Up,
            };
            let servo_button = match button {
                winit::event::MouseButton::Left => MouseButton::Primary,
                winit::event::MouseButton::Middle => MouseButton::Auxiliary,
                winit::event::MouseButton::Right => MouseButton::Secondary,
                winit::event::MouseButton::Back => MouseButton::Back,
                winit::event::MouseButton::Forward => MouseButton::Forward,
                winit::event::MouseButton::Other(n) => MouseButton::Other(n),
            };
            let point = servo::DevicePoint::new(x, y);
            webview.notify_input_event(InputEvent::MouseButton(MouseButtonEvent::new(
                action,
                servo_button,
                point.into(),
            )));
        }
    }

    /// Forwards a keyboard event to the active WebView.
    pub fn handle_keyboard_input(
        &self,
        event: &winit::event::KeyEvent,
        winit_mods: winit::keyboard::ModifiersState,
    ) {
        let Some(webview) = self.tabs.active() else {
            return;
        };
        let state = match event.state {
            winit::event::ElementState::Pressed => KeyState::Down,
            winit::event::ElementState::Released => KeyState::Up,
        };
        let key = map_key(&event.logical_key);
        let mut modifiers = Modifiers::empty();
        if winit_mods.control_key() {
            modifiers.insert(Modifiers::CONTROL);
        }
        if winit_mods.alt_key() {
            modifiers.insert(Modifiers::ALT);
        }
        if winit_mods.shift_key() {
            modifiers.insert(Modifiers::SHIFT);
        }
        if winit_mods.super_key() {
            modifiers.insert(Modifiers::META);
        }
        webview.notify_input_event(InputEvent::Keyboard(KeyboardEvent::new_without_event(
            state,
            key,
            Code::Unidentified,
            Location::Standard,
            modifiers,
            event.repeat,
            false,
        )));
    }

    /// Navigates the active WebView to `url`.
    pub fn load(&self, url: Url) {
        if let Some(webview) = self.tabs.active() {
            webview.load(url);
        }
    }

    /// Reloads the active WebView.
    pub fn reload(&self) {
        if let Some(webview) = self.tabs.active() {
            webview.reload();
        }
    }

    /// Best-effort stop for the active WebView.
    ///
    /// `servo 0.6.0` does not expose a native `WebView::stop()` method, so this
    /// invokes `window.stop()` in page script when available.
    pub fn stop(&self) {
        if let Some(webview) = self.tabs.active() {
            webview.evaluate_javascript("window.stop()", |_| {});
        }
    }

    /// Best-effort find-in-page search for the active WebView.
    ///
    /// `servo 0.6.0` does not expose a native find API, so this safely serializes
    /// `query` with `serde_json` and invokes `window.find(query, false, !forward, true)`.
    pub fn find_in_page(&self, query: &str, forward: bool) {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(webview) = self.tabs.active()
            && let Ok(escaped) = serde_json::to_string(trimmed)
        {
            let backwards = if forward { "false" } else { "true" };
            let script = format!("window.find({escaped}, false, {backwards}, true)");
            webview.evaluate_javascript(script, |_| {});
        }
    }

    /// Navigates back in session history if possible.
    pub fn go_back(&self) -> bool {
        if let Some(webview) = self.tabs.active()
            && webview.can_go_back()
        {
            let _ = webview.go_back(1);
            return true;
        }
        false
    }

    /// Navigates forward in session history if possible.
    pub fn go_forward(&self) -> bool {
        if let Some(webview) = self.tabs.active()
            && webview.can_go_forward()
        {
            let _ = webview.go_forward(1);
            return true;
        }
        false
    }

    /// Adjusts the active WebView's page zoom relative to its current zoom.
    pub fn adjust_zoom(&self, delta: f32) {
        if let Some(webview) = self.tabs.active() {
            let next = (webview.page_zoom() + delta).clamp(0.25, 4.0);
            webview.set_page_zoom(next);
        }
    }

    /// Resets the active WebView's page zoom to 100%.
    pub fn reset_zoom(&self) {
        if let Some(webview) = self.tabs.active() {
            webview.set_page_zoom(1.0);
        }
    }
}

fn sanitize_size(size: PhysicalSize<u32>) -> PhysicalSize<u32> {
    PhysicalSize::new(size.width.max(1), size.height.max(1))
}

fn map_key(key: &winit::keyboard::Key) -> Key {
    match key {
        winit::keyboard::Key::Character(text) => Key::Character(text.to_string()),
        winit::keyboard::Key::Named(named) => match named {
            winit::keyboard::NamedKey::Enter => Key::Named(NamedKey::Enter),
            winit::keyboard::NamedKey::Tab => Key::Named(NamedKey::Tab),
            winit::keyboard::NamedKey::Space => Key::Character(" ".to_owned()),
            winit::keyboard::NamedKey::ArrowDown => Key::Named(NamedKey::ArrowDown),
            winit::keyboard::NamedKey::ArrowLeft => Key::Named(NamedKey::ArrowLeft),
            winit::keyboard::NamedKey::ArrowRight => Key::Named(NamedKey::ArrowRight),
            winit::keyboard::NamedKey::ArrowUp => Key::Named(NamedKey::ArrowUp),
            winit::keyboard::NamedKey::Backspace => Key::Named(NamedKey::Backspace),
            winit::keyboard::NamedKey::Delete => Key::Named(NamedKey::Delete),
            winit::keyboard::NamedKey::End => Key::Named(NamedKey::End),
            winit::keyboard::NamedKey::Escape => Key::Named(NamedKey::Escape),
            winit::keyboard::NamedKey::Home => Key::Named(NamedKey::Home),
            winit::keyboard::NamedKey::PageDown => Key::Named(NamedKey::PageDown),
            winit::keyboard::NamedKey::PageUp => Key::Named(NamedKey::PageUp),
            winit::keyboard::NamedKey::Shift => Key::Named(NamedKey::Shift),
            winit::keyboard::NamedKey::Control => Key::Named(NamedKey::Control),
            winit::keyboard::NamedKey::Alt => Key::Named(NamedKey::Alt),
            _ => Key::Named(NamedKey::Unidentified),
        },
        _ => Key::Named(NamedKey::Unidentified),
    }
}
