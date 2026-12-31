//! Servo embedding wrapper.
//!
//! This is the **only** crate in the Rustyer workspace allowed to depend on `servo`,
//! keeping engine upgrades and API churn contained to a single boundary.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use euclid::Scale;
use rustyer_blocker::{BlockDecision, BlockerStats, RequestBlocker};
use servo::{
    Code, CreateNewWebViewRequest, EventLoopWaker, InputEvent, Key, KeyState, KeyboardEvent,
    LoadStatus, Location, Modifiers, MouseButton, MouseButtonAction, MouseButtonEvent,
    MouseMoveEvent, NamedKey, PermissionRequest, RenderingContext, Servo, ServoBuilder,
    WebResourceLoad, WebResourceResponse, WebView, WebViewBuilder, WebViewDelegate, WheelDelta,
    WheelEvent, WheelMode, WindowRenderingContext,
};
use thiserror::Error;
use tracing::{info, warn};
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

struct Delegate<H: EngineHost> {
    host: Rc<H>,
    rendering_context: Rc<WindowRenderingContext>,
    tabs: Rc<TabStore>,
    blocker: Rc<RefCell<RequestBlocker>>,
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
    }

    fn notify_page_title_changed(&self, webview: WebView, title: Option<String>) {
        if self.tabs.active().is_some_and(|w| w.id() == webview.id()) {
            self.host.on_title_changed(title.as_deref());
        }
    }

    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
        if self.tabs.active().is_some_and(|w| w.id() == webview.id()) {
            let loading = !matches!(status, LoadStatus::Complete);
            self.host.on_load_status_changed(loading);
        }
    }

    fn request_create_new(&self, _parent_webview: WebView, request: CreateNewWebViewRequest) {
        let delegate = Rc::new(Delegate {
            host: self.host.clone(),
            rendering_context: self.rendering_context.clone(),
            tabs: self.tabs.clone(),
            blocker: self.blocker.clone(),
            private_mode: self.private_mode,
            scale_factor: self.scale_factor,
        });
        let webview = request
            .builder(self.rendering_context.clone())
            .hidpi_scale_factor(Scale::new(self.scale_factor))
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

    fn load_web_resource(&self, _webview: WebView, load: WebResourceLoad) {
        let url = load.request().url.clone();
        let decision = self.blocker.borrow_mut().check_url(&url);
        if decision == BlockDecision::Block {
            if !self.private_mode {
                info!(%url, "Blocked request");
            }
            load.intercept(WebResourceResponse::new(url)).cancel();
        }
        // Dropping `load` without intercepting sends `DoNotIntercept`.
    }

    fn request_permission(&self, _webview: WebView, request: PermissionRequest) {
        // Privacy & security default: deny until the interactive permission prompt
        // UI lands in Milestone 5.
        warn!(feature = ?request.feature(), "Denying permission request by default");
        request.deny();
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

/// Owns the Servo instance, window rendering surface, and open tabs ([`WebView`]s).
pub struct Engine {
    servo: Servo,
    rendering_context: Rc<WindowRenderingContext>,
    tabs: Rc<TabStore>,
    blocker: Rc<RefCell<RequestBlocker>>,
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
        let rendering_context = Rc::new(
            WindowRenderingContext::new(display_handle, window_handle, window.inner_size())
                .map_err(|err| EngineError::RenderingContext(format!("{err:?}")))?,
        );
        let _ = rendering_context.make_current();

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
        let scale_factor = window.scale_factor() as f32;

        let make_delegate: Rc<dyn Fn() -> Rc<dyn WebViewDelegate>> = {
            let host = host.clone();
            let rendering_context = rendering_context.clone();
            let tabs = tabs.clone();
            let blocker = blocker.clone();
            Rc::new(move || {
                Rc::new(Delegate {
                    host: host.clone(),
                    rendering_context: rendering_context.clone(),
                    tabs: tabs.clone(),
                    blocker: blocker.clone(),
                    private_mode,
                    scale_factor,
                })
            })
        };

        let webview = WebViewBuilder::new(&servo, rendering_context.clone())
            .url(initial_url)
            .hidpi_scale_factor(Scale::new(scale_factor))
            .delegate(make_delegate())
            .build();
        tabs.webviews.borrow_mut().push(webview);

        Ok(Self {
            servo,
            rendering_context,
            tabs,
            blocker,
            delegate_factory: make_delegate,
            scale_factor,
        })
    }

    /// Enables or disables request blocking for all tabs.
    pub fn set_adblock_enabled(&self, enabled: bool) {
        self.blocker.borrow_mut().set_enabled(enabled);
    }

    /// Returns whether request blocking is currently enabled.
    pub fn is_adblock_enabled(&self) -> bool {
        self.blocker.borrow().is_enabled()
    }

    /// Returns local-only request blocker counters.
    pub fn blocker_stats(&self) -> BlockerStats {
        self.blocker.borrow().stats()
    }

    /// Processes pending Servo internal tasks (networking, layout, script, input).
    pub fn spin(&self) {
        self.servo.spin_event_loop();
    }

    /// Paints the active WebView and presents the rendered frame.
    pub fn paint_and_present(&self) {
        if let Some(webview) = self.tabs.active() {
            webview.paint();
            self.rendering_context.present();
        }
    }

    /// Resizes all open WebViews to match the new window inner size.
    pub fn resize(&self, size: PhysicalSize<u32>) {
        for webview in self.tabs.webviews.borrow().iter() {
            webview.resize(size);
        }
    }

    /// Opens a new tab navigated to `url` and switches focus to it.
    pub fn new_tab(&self, url: Url) {
        let webview = WebViewBuilder::new(&self.servo, self.rendering_context.clone())
            .url(url)
            .hidpi_scale_factor(Scale::new(self.scale_factor))
            .delegate((self.delegate_factory)())
            .build();
        let new_idx = {
            let mut views = self.tabs.webviews.borrow_mut();
            views.push(webview);
            views.len() - 1
        };
        self.tabs.activate(new_idx);
    }

    /// Closes the active tab. Returns `false` if it was the last remaining tab.
    pub fn close_active_tab(&self) -> bool {
        let mut views = self.tabs.webviews.borrow_mut();
        if views.len() <= 1 {
            return false;
        }
        let idx = self.tabs.active_index.get().min(views.len() - 1);
        views.remove(idx);
        let next_idx = idx.min(views.len() - 1);
        drop(views);
        self.tabs.active_index.set(usize::MAX);
        self.tabs.activate(next_idx);
        true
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
