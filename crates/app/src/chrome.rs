//! Browser UI chrome built with `egui` and rendered via `egui_glow`.
//!
//! Provides:
//! - Tab strip with loading indicators, close buttons, new-tab button, and Private badge
//! - Navigation toolbar (Back, Forward, Reload/Stop, editable address bar, Bookmark star,
//!   Blocker shield + counter, zoom chip, drawer toggle)
//! - Right-hand drawer for History, Bookmarks, and Settings

use std::sync::Arc;

use egui::{
    Align, Color32, Context, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Stroke,
    Vec2,
};
use rustyer_blocker::BlockerStats;
use rustyer_config::{SearchEngine, Settings};
use rustyer_engine::{PermissionPrompt, TabInfo, ViewportBlitCallback};
use rustyer_storage::{Bookmark, DownloadRecord, DownloadStatus, HistoryEntry};

use crate::downloads::format_bytes;

/// Which page of the right-hand browser drawer is currently visible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerTab {
    History,
    Bookmarks,
    Downloads,
    Settings,
}

/// Actions emitted by the chrome UI to be executed by the application controller.
#[derive(Debug, Clone)]
pub enum ChromeAction {
    Navigate(String),
    OpenInNewTab(String),
    GoBack,
    GoForward,
    Reload,
    Stop,
    NewTab,
    SwitchTab(usize),
    DuplicateTab(usize),
    CloseTab(usize),
    CloseOtherTabs(usize),
    FindInPage {
        query: String,
        forward: bool,
    },
    ToggleBookmark,
    RemoveBookmark(String),
    RequestBookmarks,
    RequestHistory,
    ClearHistory,
    StartDownload(String),
    CancelDownload(String),
    RequestDownloads,
    ClearCompletedDownloads,
    ToggleAdblock(bool),
    AllowCurrentSite,
    ResolvePermission {
        id: u64,
        allow: bool,
        remember: bool,
    },
    SaveSettings(Settings),
    ResetZoom,
}

/// Transient state backing the browser chrome.
pub struct ChromeState {
    pub address_text: String,
    pub focus_address_bar: bool,
    pub address_error: Option<String>,
    pub find_bar_open: bool,
    pub focus_find_bar: bool,
    pub find_query: String,
    pub drawer: Option<DrawerTab>,
    pub blocker_popover_open: bool,
    pub history: Vec<HistoryEntry>,
    pub history_filter: String,
    pub bookmarks: Vec<Bookmark>,
    pub bookmark_filter: String,
    pub downloads: Vec<DownloadRecord>,
    pub download_url_input: String,
    pub download_error: Option<String>,
    pub settings_draft: Settings,
    /// Last computed web content viewport rect in logical points.
    pub viewport_rect_points: egui::Rect,
    /// Whether the pointer is currently over a UI element instead of the web viewport.
    pub pointer_over_chrome: bool,
    /// Whether an `egui` text field currently owns keyboard focus.
    pub wants_keyboard: bool,
    /// Whether an `egui` widget wants pointer input.
    pub wants_pointer: bool,
}

impl ChromeState {
    pub fn new(initial_url: String, settings: Settings) -> Self {
        Self {
            address_text: initial_url,
            focus_address_bar: false,
            address_error: None,
            find_bar_open: false,
            focus_find_bar: false,
            find_query: String::new(),
            drawer: None,
            blocker_popover_open: false,
            history: Vec::new(),
            history_filter: String::new(),
            bookmarks: Vec::new(),
            bookmark_filter: String::new(),
            downloads: Vec::new(),
            download_url_input: String::new(),
            download_error: None,
            settings_draft: settings,
            viewport_rect_points: egui::Rect::NOTHING,
            pointer_over_chrome: false,
            wants_keyboard: false,
            wants_pointer: false,
        }
    }

    pub fn set_address(&mut self, url: &str) {
        self.address_text = url.to_owned();
        self.address_error = None;
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.bookmarks.iter().any(|b| b.url == url)
    }

    pub fn toggle_drawer(&mut self, tab: DrawerTab, actions: &mut Vec<ChromeAction>) {
        if self.drawer == Some(tab) {
            self.drawer = None;
        } else {
            self.drawer = Some(tab);
            match tab {
                DrawerTab::History => actions.push(ChromeAction::RequestHistory),
                DrawerTab::Bookmarks => actions.push(ChromeAction::RequestBookmarks),
                DrawerTab::Downloads => actions.push(ChromeAction::RequestDownloads),
                DrawerTab::Settings => {}
            }
        }
    }
}

/// Read-only snapshot of engine state rendered in the current frame.
pub struct ChromeSnapshot<'a> {
    pub tabs: &'a [TabInfo],
    pub active_tab: usize,
    pub active_url: &'a str,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub is_loading: bool,
    pub zoom: f32,
    pub adblock_enabled: bool,
    pub blocker_stats: BlockerStats,
    pub blocker_rule_count: usize,
    pub private_mode: bool,
    pub pending_permission: Option<PermissionPrompt>,
    pub viewport_blit: Option<ViewportBlitCallback>,
}

/// Applies a clean, dark-neutral privacy browser theme to `egui::Context`.
pub fn apply_theme(ctx: &Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = Color32::from_rgb(24, 26, 31);
    visuals.panel_fill = Color32::from_rgb(28, 30, 36);
    visuals.faint_bg_color = Color32::from_rgb(36, 39, 46);
    visuals.extreme_bg_color = Color32::from_rgb(18, 20, 24);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(40, 44, 52);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(52, 57, 68);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.bg_fill = Color32::from_rgb(66, 73, 88);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);
    visuals.selection.bg_fill = Color32::from_rgb(76, 130, 224);
    ctx.set_visuals(visuals);
}

/// Draws the entire browser chrome and central Servo viewport, returning user actions.
pub fn render(
    root_ui: &mut egui::Ui,
    state: &mut ChromeState,
    snapshot: ChromeSnapshot<'_>,
) -> Vec<ChromeAction> {
    let ctx = root_ui.ctx().clone();
    let mut actions = Vec::new();
    let accent = if snapshot.private_mode {
        Color32::from_rgb(147, 112, 219)
    } else {
        Color32::from_rgb(76, 130, 224)
    };

    // --- Tab strip ---
    egui::Panel::top("rustyer_tabs")
        .exact_size(34.0)
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(20, 22, 27))
                .inner_margin(Margin::symmetric(6, 4)),
        )
        .show(root_ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;

                if snapshot.private_mode {
                    let badge = Frame::new()
                        .fill(Color32::from_rgb(68, 45, 110))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(6, 2));
                    badge.show(ui, |ui| {
                        ui.label(
                            RichText::new("Private")
                                .size(11.0)
                                .strong()
                                .color(Color32::from_rgb(225, 205, 255)),
                        );
                    });
                }

                ScrollArea::horizontal()
                    .id_salt("tab_strip_scroll")
                    .auto_shrink([true, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let tab_count = snapshot.tabs.len();
                            for (idx, tab) in snapshot.tabs.iter().enumerate() {
                                let is_active = idx == snapshot.active_tab;
                                let bg = if is_active {
                                    Color32::from_rgb(38, 42, 50)
                                } else {
                                    Color32::from_rgb(26, 29, 35)
                                };
                                let stroke = if is_active {
                                    Stroke::new(1.0, accent)
                                } else {
                                    Stroke::new(1.0, Color32::from_rgb(42, 46, 54))
                                };

                                Frame::new()
                                    .fill(bg)
                                    .stroke(stroke)
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(Margin::symmetric(8, 3))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            if tab.loading {
                                                ui.spinner();
                                            }
                                            let label = truncate_label(&tab.title, 24);
                                            let text = RichText::new(label).size(12.0).color(
                                                if is_active {
                                                    Color32::WHITE
                                                } else {
                                                    Color32::from_rgb(185, 192, 205)
                                                },
                                            );
                                            let resp = ui.add(
                                                egui::Button::new(text).frame(false).truncate(),
                                            );
                                            if resp.clicked() {
                                                actions.push(ChromeAction::SwitchTab(idx));
                                            }
                                            let resp = resp.on_hover_text(&tab.title);
                                            resp.context_menu(|ui| {
                                                if ui.button("Reload").clicked() {
                                                    actions.push(ChromeAction::SwitchTab(idx));
                                                    actions.push(ChromeAction::Reload);
                                                    ui.close();
                                                }
                                                if ui.button("Duplicate tab").clicked() {
                                                    actions.push(ChromeAction::DuplicateTab(idx));
                                                    ui.close();
                                                }
                                                if !tab.url.is_empty()
                                                    && ui.button("Copy URL").clicked()
                                                {
                                                    ui.ctx().copy_text(tab.url.clone());
                                                    ui.close();
                                                }
                                                if tab_count > 1 {
                                                    ui.separator();
                                                    if ui.button("Close tab").clicked() {
                                                        actions.push(ChromeAction::CloseTab(idx));
                                                        ui.close();
                                                    }
                                                    if ui.button("Close other tabs").clicked() {
                                                        actions.push(ChromeAction::CloseOtherTabs(
                                                            idx,
                                                        ));
                                                        ui.close();
                                                    }
                                                }
                                            });

                                            if tab_count > 1 {
                                                let close_btn = ui.add(
                                                    egui::Button::new(
                                                        RichText::new("×").size(12.0).color(
                                                            Color32::from_rgb(160, 168, 182),
                                                        ),
                                                    )
                                                    .frame(false)
                                                    .min_size(Vec2::splat(16.0)),
                                                );
                                                if close_btn.on_hover_text("Close tab").clicked() {
                                                    actions.push(ChromeAction::CloseTab(idx));
                                                }
                                            }
                                        });
                                    });
                            }
                        });
                    });

                if ui
                    .button(RichText::new("+").size(14.0).strong())
                    .on_hover_text("New tab (Ctrl+T)")
                    .clicked()
                {
                    actions.push(ChromeAction::NewTab);
                }
            });
        });

    // --- Navigation toolbar ---
    egui::Panel::top("rustyer_toolbar")
        .exact_size(40.0)
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(28, 30, 36))
                .inner_margin(Margin::symmetric(8, 5))
                .stroke(Stroke::new(1.0, Color32::from_rgb(42, 46, 54))),
        )
        .show(root_ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;

                if ui
                    .add_enabled(snapshot.can_go_back, egui::Button::new("◀"))
                    .on_hover_text("Back (Alt+Left)")
                    .clicked()
                {
                    actions.push(ChromeAction::GoBack);
                }
                if ui
                    .add_enabled(snapshot.can_go_forward, egui::Button::new("▶"))
                    .on_hover_text("Forward (Alt+Right)")
                    .clicked()
                {
                    actions.push(ChromeAction::GoForward);
                }
                if snapshot.is_loading {
                    if ui.button("✕").on_hover_text("Stop (Esc)").clicked() {
                        actions.push(ChromeAction::Stop);
                    }
                } else if ui.button("↻").on_hover_text("Reload (Ctrl+R)").clicked() {
                    actions.push(ChromeAction::Reload);
                }

                // Right-side controls first so the address bar gets the remaining width cleanly.
                let is_bookmarked = state.is_bookmarked(snapshot.active_url);
                let mut right_width = 0.0;
                right_width += 190.0; // Approximate reserve for star + blocker + menu.
                if (snapshot.zoom - 1.0).abs() > 0.01 {
                    right_width += 52.0;
                }

                let bar_width = (ui.available_width() - right_width).max(120.0);

                // Subtle TLS / scheme indicator chip inside the toolbar.
                let (scheme_label, scheme_color) = scheme_indicator(snapshot.active_url);
                Frame::new()
                    .fill(Color32::from_rgb(38, 42, 50))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(Margin::symmetric(5, 3))
                    .show(ui, |ui| {
                        ui.label(RichText::new(scheme_label).size(10.0).color(scheme_color));
                    });

                let address_id = egui::Id::unique("rustyer_address_bar");
                let text_edit = egui::TextEdit::singleline(&mut state.address_text)
                    .id(address_id)
                    .hint_text("Search or enter address…")
                    .desired_width(bar_width)
                    .margin(Margin::symmetric(8, 5));
                let resp = ui.add(text_edit);
                if state.focus_address_bar {
                    resp.request_focus();
                    if let Some(mut edit_state) = egui::TextEdit::load_state(&ctx, address_id) {
                        let ccursor = egui::text::CCursor::new(state.address_text.chars().count());
                        edit_state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                ccursor,
                            )));
                        edit_state.store(&ctx, address_id);
                    }
                    state.focus_address_bar = false;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    actions.push(ChromeAction::Navigate(state.address_text.clone()));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let menu_btn = ui
                        .selectable_label(state.drawer.is_some(), "☰")
                        .on_hover_text("History, Bookmarks & Settings");
                    if menu_btn.clicked() {
                        if state.drawer.is_some() {
                            state.drawer = None;
                        } else {
                            state.drawer = Some(DrawerTab::History);
                            actions.push(ChromeAction::RequestHistory);
                        }
                    }

                    let shield_text = if snapshot.adblock_enabled {
                        format!("Shield {}", snapshot.blocker_stats.blocked)
                    } else {
                        "Shield Off".to_owned()
                    };
                    let shield_color = if snapshot.adblock_enabled {
                        Color32::from_rgb(104, 211, 145)
                    } else {
                        Color32::from_rgb(160, 168, 182)
                    };
                    let shield_btn = ui
                        .add(
                            egui::Button::new(
                                RichText::new(shield_text).size(11.5).color(shield_color),
                            )
                            .selected(state.blocker_popover_open),
                        )
                        .on_hover_text("Ad & tracker blocker (Ctrl+Shift+D)");
                    if shield_btn.clicked() {
                        state.blocker_popover_open = !state.blocker_popover_open;
                    }

                    let star_label = if is_bookmarked { "★" } else { "☆" };
                    let star_color = if is_bookmarked {
                        Color32::from_rgb(246, 201, 69)
                    } else {
                        Color32::from_rgb(200, 206, 218)
                    };
                    if ui
                        .button(RichText::new(star_label).size(14.0).color(star_color))
                        .on_hover_text("Bookmark page (Ctrl+B)")
                        .clicked()
                    {
                        actions.push(ChromeAction::ToggleBookmark);
                    }

                    if (snapshot.zoom - 1.0).abs() > 0.01 {
                        let pct = format!("{}%", (snapshot.zoom * 100.0).round() as i32);
                        if ui
                            .button(RichText::new(pct).size(11.0))
                            .on_hover_text("Reset zoom (Ctrl+0)")
                            .clicked()
                        {
                            actions.push(ChromeAction::ResetZoom);
                        }
                    }
                });
            });
        });

    // --- Optional navigation error bar ---
    if let Some(err) = state.address_error.clone() {
        egui::Panel::top("rustyer_address_error")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(76, 30, 34))
                    .inner_margin(Margin::symmetric(10, 4)),
            )
            .show(root_ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Blocked navigation: {err}"))
                            .size(12.0)
                            .color(Color32::from_rgb(255, 200, 200)),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Dismiss").clicked() {
                            state.address_error = None;
                        }
                    });
                });
            });
    }

    // --- Interactive per-origin permission prompt bar ---
    if let Some(prompt) = snapshot.pending_permission.clone() {
        egui::Panel::top("rustyer_permission_bar")
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(38, 44, 58))
                    .inner_margin(Margin::symmetric(10, 6))
                    .stroke(Stroke::new(1.0, Color32::from_rgb(76, 130, 224))),
            )
            .show(root_ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} wants permission: {}",
                            prompt.origin, prompt.feature
                        ))
                        .size(12.0)
                        .color(Color32::WHITE),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Always Block").clicked() {
                            actions.push(ChromeAction::ResolvePermission {
                                id: prompt.id,
                                allow: false,
                                remember: true,
                            });
                        }
                        if ui.small_button("Block").clicked() {
                            actions.push(ChromeAction::ResolvePermission {
                                id: prompt.id,
                                allow: false,
                                remember: false,
                            });
                        }
                        if ui.small_button("Always Allow").clicked() {
                            actions.push(ChromeAction::ResolvePermission {
                                id: prompt.id,
                                allow: true,
                                remember: true,
                            });
                        }
                        if ui.small_button("Allow").clicked() {
                            actions.push(ChromeAction::ResolvePermission {
                                id: prompt.id,
                                allow: true,
                                remember: false,
                            });
                        }
                    });
                });
            });
    }

    // --- Optional find-in-page bar (Ctrl+F) ---
    if state.find_bar_open {
        egui::Panel::top("rustyer_find_bar")
            .exact_size(34.0)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(32, 35, 42))
                    .inner_margin(Margin::symmetric(10, 4))
                    .stroke(Stroke::new(1.0, Color32::from_rgb(48, 53, 64))),
            )
            .show(root_ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Find:").size(12.0));
                    let find_id = egui::Id::unique("rustyer_find_input");
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut state.find_query)
                            .id(find_id)
                            .hint_text("Search page…")
                            .desired_width(220.0),
                    );
                    if state.focus_find_bar {
                        resp.request_focus();
                        state.focus_find_bar = false;
                    }
                    let shift = ui.input(|i| i.modifiers.shift);
                    if (resp.has_focus() || resp.lost_focus())
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    {
                        actions.push(ChromeAction::FindInPage {
                            query: state.find_query.clone(),
                            forward: !shift,
                        });
                        resp.request_focus();
                    }
                    if ui
                        .small_button("▲")
                        .on_hover_text("Previous (Shift+Enter)")
                        .clicked()
                    {
                        actions.push(ChromeAction::FindInPage {
                            query: state.find_query.clone(),
                            forward: false,
                        });
                    }
                    if ui.small_button("▼").on_hover_text("Next (Enter)").clicked() {
                        actions.push(ChromeAction::FindInPage {
                            query: state.find_query.clone(),
                            forward: true,
                        });
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("×").on_hover_text("Close (Esc)").clicked() {
                            state.find_bar_open = false;
                        }
                    });
                });
            });
    }

    // --- Right-hand drawer (History / Bookmarks / Downloads / Settings) ---
    if let Some(active_drawer) = state.drawer {
        egui::Panel::right("rustyer_drawer")
            .default_size(340.0)
            .size_range(280.0..=500.0)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(26, 28, 34))
                    .inner_margin(Margin::same(10))
                    .stroke(Stroke::new(1.0, Color32::from_rgb(45, 50, 60))),
            )
            .show(root_ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(active_drawer == DrawerTab::History, "History")
                        .clicked()
                    {
                        state.drawer = Some(DrawerTab::History);
                        actions.push(ChromeAction::RequestHistory);
                    }
                    if ui
                        .selectable_label(active_drawer == DrawerTab::Bookmarks, "Bookmarks")
                        .clicked()
                    {
                        state.drawer = Some(DrawerTab::Bookmarks);
                        actions.push(ChromeAction::RequestBookmarks);
                    }
                    if ui
                        .selectable_label(active_drawer == DrawerTab::Downloads, "Downloads")
                        .clicked()
                    {
                        state.drawer = Some(DrawerTab::Downloads);
                        actions.push(ChromeAction::RequestDownloads);
                    }
                    if ui
                        .selectable_label(active_drawer == DrawerTab::Settings, "Settings")
                        .clicked()
                    {
                        state.drawer = Some(DrawerTab::Settings);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("×").on_hover_text("Close panel").clicked() {
                            state.drawer = None;
                        }
                    });
                });
                ui.separator();

                match active_drawer {
                    DrawerTab::History => render_history_drawer(ui, state, &mut actions),
                    DrawerTab::Bookmarks => {
                        render_bookmarks_drawer(ui, state, snapshot.active_url, &mut actions);
                    }
                    DrawerTab::Downloads => {
                        render_downloads_drawer(ui, state, snapshot.active_url, &mut actions);
                    }
                    DrawerTab::Settings => {
                        render_settings_drawer(ui, state, &snapshot, &mut actions);
                    }
                }
            });
    }

    // --- Blocker popover window ---
    if state.blocker_popover_open {
        let mut open = state.blocker_popover_open;
        egui::Window::new("Privacy Shield")
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .default_width(240.0)
            .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-16.0, 80.0))
            .show(&ctx, |ui| {
                let mut enabled = snapshot.adblock_enabled;
                if ui.checkbox(&mut enabled, "Block ads & trackers").changed() {
                    actions.push(ChromeAction::ToggleAdblock(enabled));
                }
                ui.separator();
                ui.label(format!("Blocked: {}", snapshot.blocker_stats.blocked));
                ui.label(format!("Allowed: {}", snapshot.blocker_stats.allowed));
                ui.label(format!("Active rules: {}", snapshot.blocker_rule_count));
                if !snapshot.active_url.is_empty() {
                    ui.separator();
                    if ui.button("Allowlist current site").clicked() {
                        actions.push(ChromeAction::AllowCurrentSite);
                    }
                }
            });
        state.blocker_popover_open = open;
    }

    // --- Central Servo WebView viewport ---
    let mut viewport_rect = egui::Rect::NOTHING;
    let blit_cb = snapshot.viewport_blit;
    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(Color32::from_rgb(18, 20, 24)))
        .show(root_ui, |ui| {
            let rect = ui.max_rect();
            viewport_rect = rect;
            if let Some(cb) = blit_cb {
                let cb = Arc::new(cb);
                let paint_cb = egui::PaintCallback {
                    rect,
                    callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                        let vp = info.viewport_in_pixels();
                        if vp.width_px > 0 && vp.height_px > 0 {
                            cb(
                                painter.gl(),
                                [vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px],
                            );
                        }
                    })),
                };
                ui.painter().add(paint_cb);
            }
        });

    state.viewport_rect_points = viewport_rect;
    state.wants_keyboard = ctx.egui_wants_keyboard_input();
    state.wants_pointer = ctx.egui_wants_pointer_input();
    state.pointer_over_chrome = ctx
        .input(|i| i.pointer.latest_pos())
        .is_some_and(|pos| !viewport_rect.contains(pos))
        || state.blocker_popover_open && ctx.is_pointer_over_egui();

    actions
}

fn render_history_drawer(
    ui: &mut egui::Ui,
    state: &mut ChromeState,
    actions: &mut Vec<ChromeAction>,
) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.history_filter)
                .hint_text("Filter history…")
                .desired_width(ui.available_width() - 108.0),
        );
        if ui.small_button("Refresh").clicked() {
            actions.push(ChromeAction::RequestHistory);
        }
        if ui.small_button("Clear").clicked() {
            actions.push(ChromeAction::ClearHistory);
        }
    });
    ui.add_space(6.0);

    let query = state.history_filter.to_ascii_lowercase();
    ScrollArea::vertical()
        .id_salt("history_list")
        .show(ui, |ui| {
            let mut shown = 0usize;
            for entry in &state.history {
                if !query.is_empty()
                    && !entry.url.to_ascii_lowercase().contains(&query)
                    && !entry.title.to_ascii_lowercase().contains(&query)
                {
                    continue;
                }
                shown += 1;
                let title = if entry.title.trim().is_empty() {
                    &entry.url
                } else {
                    &entry.title
                };
                let resp = ui
                    .selectable_label(false, truncate_label(title, 38))
                    .on_hover_text(&entry.url);
                if resp.clicked() {
                    actions.push(ChromeAction::Navigate(entry.url.clone()));
                }
                resp.context_menu(|ui| {
                    if ui.button("Open in new tab").clicked() {
                        actions.push(ChromeAction::OpenInNewTab(entry.url.clone()));
                        ui.close();
                    }
                    if ui.button("Copy URL").clicked() {
                        ui.ctx().copy_text(entry.url.clone());
                        ui.close();
                    }
                });
                ui.label(
                    RichText::new(truncate_label(&entry.url, 42))
                        .size(10.5)
                        .color(Color32::from_rgb(145, 154, 168)),
                );
                ui.add_space(4.0);
            }
            if shown == 0 {
                ui.label(
                    RichText::new("No history entries yet.")
                        .italics()
                        .color(Color32::from_rgb(145, 154, 168)),
                );
            }
        });
}

fn render_bookmarks_drawer(
    ui: &mut egui::Ui,
    state: &mut ChromeState,
    active_url: &str,
    actions: &mut Vec<ChromeAction>,
) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.bookmark_filter)
                .hint_text("Filter bookmarks…")
                .desired_width(ui.available_width() - 62.0),
        );
        if !active_url.is_empty() && ui.small_button("+ Save").clicked() {
            actions.push(ChromeAction::ToggleBookmark);
        }
    });
    ui.add_space(6.0);

    let query = state.bookmark_filter.to_ascii_lowercase();
    ScrollArea::vertical()
        .id_salt("bookmarks_list")
        .show(ui, |ui| {
            let mut shown = 0usize;
            for bm in &state.bookmarks {
                if !query.is_empty()
                    && !bm.url.to_ascii_lowercase().contains(&query)
                    && !bm.title.to_ascii_lowercase().contains(&query)
                {
                    continue;
                }
                shown += 1;
                ui.horizontal(|ui| {
                    let title = if bm.title.trim().is_empty() {
                        &bm.url
                    } else {
                        &bm.title
                    };
                    let resp = ui
                        .add(
                            egui::Button::new(truncate_label(title, 30))
                                .frame(false)
                                .truncate(),
                        )
                        .on_hover_text(&bm.url);
                    if resp.clicked() {
                        actions.push(ChromeAction::Navigate(bm.url.clone()));
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Open in new tab").clicked() {
                            actions.push(ChromeAction::OpenInNewTab(bm.url.clone()));
                            ui.close();
                        }
                        if ui.button("Copy URL").clicked() {
                            ui.ctx().copy_text(bm.url.clone());
                            ui.close();
                        }
                        ui.separator();
                        if ui.button("Remove bookmark").clicked() {
                            actions.push(ChromeAction::RemoveBookmark(bm.url.clone()));
                            ui.close();
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button("×")
                            .on_hover_text("Remove bookmark")
                            .clicked()
                        {
                            actions.push(ChromeAction::RemoveBookmark(bm.url.clone()));
                        }
                    });
                });
                ui.label(
                    RichText::new(truncate_label(&bm.url, 40))
                        .size(10.5)
                        .color(Color32::from_rgb(145, 154, 168)),
                );
                ui.add_space(4.0);
            }
            if shown == 0 {
                ui.label(
                    RichText::new("No bookmarks saved yet.")
                        .italics()
                        .color(Color32::from_rgb(145, 154, 168)),
                );
            }
        });
}

fn render_downloads_drawer(
    ui: &mut egui::Ui,
    state: &mut ChromeState,
    active_url: &str,
    actions: &mut Vec<ChromeAction>,
) {
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut state.download_url_input)
                .hint_text("https://example.com/file.zip")
                .desired_width(ui.available_width() - 56.0),
        );
        if ui.small_button("Get").clicked() && !state.download_url_input.trim().is_empty() {
            actions.push(ChromeAction::StartDownload(
                state.download_url_input.trim().to_owned(),
            ));
            state.download_url_input.clear();
        }
    });
    ui.horizontal(|ui| {
        if !active_url.is_empty()
            && (active_url.starts_with("http://") || active_url.starts_with("https://"))
            && ui.small_button("Save current page").clicked()
        {
            actions.push(ChromeAction::StartDownload(active_url.to_owned()));
        }
        if ui.small_button("Clear finished").clicked() {
            actions.push(ChromeAction::ClearCompletedDownloads);
        }
    });
    if let Some(err) = state.download_error.clone() {
        ui.label(
            RichText::new(err)
                .size(11.0)
                .color(Color32::from_rgb(255, 180, 180)),
        );
    }
    ui.add_space(6.0);

    ScrollArea::vertical()
        .id_salt("downloads_list")
        .show(ui, |ui| {
            if state.downloads.is_empty() {
                ui.label(
                    RichText::new("No downloads yet.")
                        .italics()
                        .color(Color32::from_rgb(145, 154, 168)),
                );
                return;
            }
            for item in &state.downloads {
                let file_name = item
                    .target_path
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(&item.target_path);
                ui.group(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(truncate_label(file_name, 26)).strong())
                            .on_hover_text(&item.target_path);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if item.status == DownloadStatus::InProgress
                                && ui.small_button("Cancel").clicked()
                            {
                                actions
                                    .push(ChromeAction::CancelDownload(item.target_path.clone()));
                            }
                        });
                    });
                    let (status_label, status_color) = match item.status {
                        DownloadStatus::InProgress => {
                            ("Downloading", Color32::from_rgb(144, 205, 244))
                        }
                        DownloadStatus::Completed => {
                            ("Completed", Color32::from_rgb(104, 211, 145))
                        }
                        DownloadStatus::Failed => ("Failed", Color32::from_rgb(252, 129, 129)),
                        DownloadStatus::Cancelled => {
                            ("Cancelled", Color32::from_rgb(160, 168, 182))
                        }
                    };
                    let size_text = match item.total_bytes {
                        Some(total) => format!(
                            "{} / {}",
                            format_bytes(item.received_bytes),
                            format_bytes(total)
                        ),
                        None => format_bytes(item.received_bytes),
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(status_label).size(11.0).color(status_color));
                        ui.label(
                            RichText::new(size_text)
                                .size(11.0)
                                .color(Color32::from_rgb(160, 168, 182)),
                        );
                    });
                    if item.status == DownloadStatus::InProgress
                        && let Some(total) = item.total_bytes
                        && total > 0
                    {
                        let progress = (item.received_bytes as f32 / total as f32).clamp(0.0, 1.0);
                        ui.add(egui::ProgressBar::new(progress).desired_height(4.0));
                    }
                });
                ui.add_space(4.0);
            }
        });
}

fn render_settings_drawer(
    ui: &mut egui::Ui,
    state: &mut ChromeState,
    snapshot: &ChromeSnapshot<'_>,
    actions: &mut Vec<ChromeAction>,
) {
    ScrollArea::vertical()
        .id_salt("settings_scroll")
        .show(ui, |ui| {
            if snapshot.private_mode {
                ui.label(
                    RichText::new("Private mode: settings apply for this session only.")
                        .size(11.5)
                        .color(Color32::from_rgb(200, 175, 255)),
                );
                ui.add_space(6.0);
            }

            ui.label(RichText::new("Homepage").strong());
            ui.add(
                egui::TextEdit::singleline(&mut state.settings_draft.homepage)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(8.0);

            ui.label(RichText::new("Search engine").strong());
            let presets = SearchEngine::presets();
            egui::ComboBox::from_id_salt("search_engine_preset")
                .selected_text(&state.settings_draft.search_engine.name)
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for preset in &presets {
                        let selected = state.settings_draft.search_engine == *preset;
                        if ui.selectable_label(selected, &preset.name).clicked() {
                            state.settings_draft.search_engine = preset.clone();
                        }
                    }
                });
            ui.label(RichText::new("Query template ({query})").size(11.0));
            ui.add(
                egui::TextEdit::singleline(&mut state.settings_draft.search_engine.template)
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(8.0);

            ui.label(RichText::new("Privacy & Session").strong());
            ui.checkbox(
                &mut state.settings_draft.adblock_enabled,
                "Enable ad & tracker blocker",
            );
            ui.checkbox(
                &mut state.settings_draft.restore_session,
                "Restore previous session on launch",
            );
            ui.checkbox(
                &mut state.settings_draft.private_mode_default,
                "Default to Private mode on launch",
            );
            ui.label(
                RichText::new(format!(
                    "Loaded rules: {} | Blocked this session: {}",
                    snapshot.blocker_rule_count, snapshot.blocker_stats.blocked
                ))
                .size(11.0)
                .color(Color32::from_rgb(155, 165, 180)),
            );
            ui.add_space(10.0);

            if ui.button("Save settings").clicked() {
                actions.push(ChromeAction::SaveSettings(state.settings_draft.clone()));
            }
        });
}

fn scheme_indicator(url: &str) -> (&'static str, Color32) {
    if url.starts_with("https://") {
        ("HTTPS", Color32::from_rgb(104, 211, 145))
    } else if url.starts_with("http://") {
        ("HTTP", Color32::from_rgb(246, 173, 85))
    } else if url.starts_with("about:") {
        ("ABOUT", Color32::from_rgb(144, 205, 244))
    } else {
        ("URL", Color32::from_rgb(160, 168, 182))
    }
}

fn truncate_label(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
