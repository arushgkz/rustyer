//! Browser UI chrome built with `egui` and rendered via `egui_glow`.
//!
//! Provides:
//! - Tab strip with loading indicators, close buttons, new-tab button, and Private badge
//! - Navigation toolbar (Back, Forward, Reload/Stop, editable address bar, Bookmark star,
//!   Blocker shield + counter, zoom chip, drawer toggle)
//! - Right-hand drawer for History, Bookmarks, and Settings

use std::sync::Arc;

use crate::icons::{Icon, icon_button, paint_icon};
use egui::{
    Align, Color32, Context, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Stroke,
    Vec2,
};
use rustyer_blocker::BlockerStats;
use rustyer_config::{ACCENT_PRESETS, POPULAR_SITES, SearchEngine, Settings, WALLPAPER_PRESETS};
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
    pub hub_search_text: String,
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
            hub_search_text: String::new(),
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

/// Applies the Stitch `Rustyer — Desktop Browser Design System` tokens and fonts
/// (`Inter` for UI, `Source Code Pro` for monospace/URLs) to `egui::Context`.
pub fn apply_theme(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "inter".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../../assets/fonts/Inter.ttf"
        ))),
    );
    fonts.font_data.insert(
        "source_code_pro".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../../assets/fonts/SourceCodePro.ttf"
        ))),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .insert(0, "inter".to_owned());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .insert(0, "source_code_pro".to_owned());
    ctx.set_fonts(fonts);

    let mut visuals = egui::Visuals::dark();
    // Layer 0: #141211 background | Layer 1: #1F1C1A surface | Layer 2: #292523 elevated
    visuals.window_fill = Color32::from_rgb(20, 18, 17);
    visuals.panel_fill = Color32::from_rgb(31, 28, 26);
    visuals.faint_bg_color = Color32::from_rgb(41, 37, 35);
    visuals.extreme_bg_color = Color32::from_rgb(20, 18, 17);
    visuals.override_text_color = Some(Color32::from_rgb(242, 237, 232));
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(51, 48, 47));
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(41, 37, 35);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(51, 48, 47));
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(51, 48, 47);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(80, 75, 72));
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.bg_fill = Color32::from_rgb(55, 26, 14);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, Color32::from_rgb(217, 98, 43));
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    visuals.selection.bg_fill = Color32::from_rgb(217, 98, 43);
    visuals.selection.stroke = Stroke::new(1.0, Color32::from_rgb(20, 18, 17));
    visuals.window_corner_radius = CornerRadius::same(8);
    visuals.window_stroke = Stroke::new(1.0, Color32::from_rgb(51, 48, 47));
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
    let [ar, ag, ab] = state.settings_draft.theme.accent_rgb;
    let accent = if snapshot.private_mode {
        Color32::from_rgb(155, 81, 224)
    } else {
        Color32::from_rgb(ar, ag, ab)
    };

    // --- Tab strip (38px per DESIGN.md, #141211 background) ---
    egui::Panel::top("rustyer_tabs")
        .exact_size(38.0)
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(20, 18, 17))
                .inner_margin(Margin::symmetric(8, 5)),
        )
        .show(root_ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                // Rustyer brand mark + label (matches MainBrowserWindow.html).
                let (logo_rect, _) =
                    ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::hover());
                paint_icon(ui.painter(), logo_rect, Icon::Logo, accent);
                ui.label(
                    RichText::new("Rustyer")
                        .size(12.5)
                        .strong()
                        .color(Color32::from_rgb(242, 237, 232)),
                );
                ui.add_space(4.0);

                if snapshot.private_mode {
                    let badge = Frame::new()
                        .fill(Color32::from_rgb(55, 26, 14))
                        .stroke(Stroke::new(1.0, accent))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(7, 2));
                    badge.show(ui, |ui| {
                        ui.label(
                            RichText::new("Private")
                                .size(11.0)
                                .strong()
                                .color(Color32::from_rgb(255, 181, 152)),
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
                                    Color32::from_rgb(31, 28, 26)
                                } else {
                                    Color32::from_rgb(20, 18, 17)
                                };
                                let stroke = if is_active {
                                    Stroke::new(1.0, accent)
                                } else {
                                    Stroke::new(1.0, Color32::from_rgb(38, 35, 33))
                                };

                                Frame::new()
                                    .fill(bg)
                                    .stroke(stroke)
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::symmetric(10, 4))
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
                                                let close_btn = icon_button(
                                                    ui,
                                                    Icon::Close,
                                                    11.0,
                                                    Vec2::splat(18.0),
                                                    Color32::from_rgb(143, 139, 137),
                                                    Color32::from_rgb(51, 48, 47),
                                                    false,
                                                    accent,
                                                    "Close tab",
                                                );
                                                if close_btn.clicked() {
                                                    actions.push(ChromeAction::CloseTab(idx));
                                                }
                                            }
                                        });
                                    });
                            }
                        });
                    });

                if icon_button(
                    ui,
                    Icon::Add,
                    14.0,
                    Vec2::splat(26.0),
                    Color32::from_rgb(175, 170, 168),
                    Color32::from_rgb(41, 37, 35),
                    false,
                    accent,
                    "New tab (Ctrl+T)",
                )
                .clicked()
                {
                    actions.push(ChromeAction::NewTab);
                }
            });
        });

    // --- Navigation toolbar (44px per DESIGN.md, #1F1C1A surface, #33302F hairline border) ---
    egui::Panel::top("rustyer_toolbar")
        .exact_size(44.0)
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(31, 28, 26))
                .inner_margin(Margin::symmetric(8, 6))
                .stroke(Stroke::new(1.0, Color32::from_rgb(51, 48, 47))),
        )
        .show(root_ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;

                let nav_color = Color32::from_rgb(200, 195, 190);
                let nav_hover = Color32::from_rgb(41, 37, 35);
                if icon_button(
                    ui,
                    Icon::ArrowBack,
                    16.0,
                    Vec2::splat(30.0),
                    if snapshot.can_go_back {
                        nav_color
                    } else {
                        Color32::from_rgb(95, 91, 89)
                    },
                    nav_hover,
                    false,
                    accent,
                    "Back (Alt+Left)",
                )
                .clicked()
                    && snapshot.can_go_back
                {
                    actions.push(ChromeAction::GoBack);
                }
                if icon_button(
                    ui,
                    Icon::ArrowForward,
                    16.0,
                    Vec2::splat(30.0),
                    if snapshot.can_go_forward {
                        nav_color
                    } else {
                        Color32::from_rgb(95, 91, 89)
                    },
                    nav_hover,
                    false,
                    accent,
                    "Forward (Alt+Right)",
                )
                .clicked()
                    && snapshot.can_go_forward
                {
                    actions.push(ChromeAction::GoForward);
                }
                if snapshot.is_loading {
                    if icon_button(
                        ui,
                        Icon::Close,
                        15.0,
                        Vec2::splat(30.0),
                        nav_color,
                        nav_hover,
                        false,
                        accent,
                        "Stop (Esc)",
                    )
                    .clicked()
                    {
                        actions.push(ChromeAction::Stop);
                    }
                } else if icon_button(
                    ui,
                    Icon::Refresh,
                    15.0,
                    Vec2::splat(30.0),
                    nav_color,
                    nav_hover,
                    false,
                    accent,
                    "Reload (Ctrl+R)",
                )
                .clicked()
                {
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
                    .fill(Color32::from_rgb(20, 18, 17))
                    .stroke(Stroke::new(1.0, Color32::from_rgb(51, 48, 47)))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let (lr, _) =
                                ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                            paint_icon(ui.painter(), lr, Icon::Lock, scheme_color);
                            ui.label(RichText::new(scheme_label).size(10.0).color(scheme_color));
                        });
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

                // Address-bar autofill dropdown (bookmarks, history, popular sites).
                let show_suggestions = resp.has_focus()
                    && !state.address_text.trim().is_empty()
                    && !state.address_text.starts_with("http://")
                    && !state.address_text.starts_with("https://");
                if show_suggestions {
                    let query = state.address_text.trim().to_ascii_lowercase();
                    let mut suggestions: Vec<(&'static str, String, String)> = Vec::new();
                    let mut push_unique = |kind: &'static str, title: String, url: String| {
                        if suggestions.len() < 7 && !suggestions.iter().any(|(_, _, u)| u == &url) {
                            suggestions.push((kind, title, url));
                        }
                    };
                    for bm in state.bookmarks.iter() {
                        if bm.url.to_ascii_lowercase().contains(&query)
                            || bm.title.to_ascii_lowercase().contains(&query)
                        {
                            push_unique("*", bm.title.clone(), bm.url.clone());
                        }
                    }
                    for item in state.history.iter() {
                        if item.url.to_ascii_lowercase().contains(&query)
                            || item.title.to_ascii_lowercase().contains(&query)
                        {
                            let title = if item.title.is_empty() {
                                item.url.clone()
                            } else {
                                item.title.clone()
                            };
                            push_unique("H", title, item.url.clone());
                        }
                    }
                    for &(name, url) in POPULAR_SITES {
                        if name.to_ascii_lowercase().contains(&query)
                            || url.to_ascii_lowercase().contains(&query)
                        {
                            push_unique("•", name.to_owned(), url.to_owned());
                        }
                    }
                    if !suggestions.is_empty() {
                        let dropdown_pos = resp.rect.left_bottom() + egui::vec2(0.0, 2.0);
                        egui::Area::new(egui::Id::unique("rustyer_autofill_dropdown"))
                            .fixed_pos(dropdown_pos)
                            .order(egui::Order::Foreground)
                            .show(&ctx, |ui| {
                                Frame::new()
                                    .fill(Color32::from_rgb(28, 31, 38))
                                    .stroke(Stroke::new(1.0, Color32::from_rgb(68, 76, 94)))
                                    .corner_radius(CornerRadius::same(6))
                                    .inner_margin(Margin::same(4))
                                    .show(ui, |ui| {
                                        ui.set_min_width(resp.rect.width().max(260.0));
                                        for (kind, title, url) in suggestions {
                                            let label = format!("{kind}  {title}  —  {url}");
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        RichText::new(label).size(12.0).color(
                                                            Color32::from_rgb(225, 230, 240),
                                                        ),
                                                    )
                                                    .frame(false)
                                                    .truncate(),
                                                )
                                                .clicked()
                                            {
                                                state.address_text = url.clone();
                                                actions.push(ChromeAction::Navigate(url));
                                            }
                                        }
                                    });
                            });
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let nav_color = Color32::from_rgb(175, 170, 168);
                    let nav_hover = Color32::from_rgb(41, 37, 35);

                    if icon_button(
                        ui,
                        Icon::MoreVert,
                        15.0,
                        Vec2::splat(28.0),
                        nav_color,
                        nav_hover,
                        state.drawer.is_some(),
                        accent,
                        "History, Bookmarks & Settings",
                    )
                    .clicked()
                    {
                        if state.drawer.is_some() {
                            state.drawer = None;
                        } else {
                            state.drawer = Some(DrawerTab::History);
                            actions.push(ChromeAction::RequestHistory);
                        }
                    }

                    if icon_button(
                        ui,
                        Icon::Settings,
                        15.0,
                        Vec2::splat(28.0),
                        nav_color,
                        nav_hover,
                        state.drawer == Some(DrawerTab::Settings),
                        accent,
                        "Settings & Theme",
                    )
                    .clicked()
                    {
                        toggle_drawer(state, DrawerTab::Settings, &mut actions);
                    }

                    if icon_button(
                        ui,
                        Icon::Download,
                        15.0,
                        Vec2::splat(28.0),
                        nav_color,
                        nav_hover,
                        state.drawer == Some(DrawerTab::Downloads),
                        accent,
                        "Downloads",
                    )
                    .clicked()
                    {
                        toggle_drawer(state, DrawerTab::Downloads, &mut actions);
                    }

                    let shield_color = if snapshot.adblock_enabled {
                        Color32::from_rgb(76, 175, 125)
                    } else {
                        Color32::from_rgb(143, 139, 137)
                    };
                    if icon_button(
                        ui,
                        Icon::Shield,
                        15.0,
                        Vec2::splat(28.0),
                        shield_color,
                        nav_hover,
                        state.blocker_popover_open,
                        accent,
                        &format!(
                            "Privacy Shield ({} blocked)",
                            snapshot.blocker_stats.blocked
                        ),
                    )
                    .clicked()
                    {
                        state.blocker_popover_open = !state.blocker_popover_open;
                    }

                    let star_icon = if is_bookmarked {
                        Icon::StarFilled
                    } else {
                        Icon::StarOutline
                    };
                    let star_color = if is_bookmarked {
                        Color32::from_rgb(229, 160, 59)
                    } else {
                        nav_color
                    };
                    if icon_button(
                        ui,
                        star_icon,
                        15.0,
                        Vec2::splat(28.0),
                        star_color,
                        nav_hover,
                        false,
                        accent,
                        "Bookmark page (Ctrl+B)",
                    )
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

    // --- First-run Search Engine setup modal ---
    if !state.settings_draft.first_run_complete && !snapshot.private_mode {
        egui::Window::new("Welcome to Rustyer — Choose your search engine")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .default_width(500.0)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(24, 27, 34))
                    .stroke(Stroke::new(1.0, Color32::from_rgb(70, 90, 130)))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(18)),
            )
            .show(&ctx, |ui| {
                ui.label(
                    RichText::new(
                        "Pick your default search engine (you can change it anytime in Settings):",
                    )
                    .size(12.5)
                    .color(Color32::from_rgb(195, 205, 220)),
                );
                ui.add_space(10.0);

                for preset in SearchEngine::preset_infos() {
                    let selected = state.settings_draft.search_engine.name == preset.engine.name;
                    let card_fill = if selected {
                        Color32::from_rgb(38, 52, 78)
                    } else {
                        Color32::from_rgb(31, 34, 42)
                    };
                    Frame::new()
                        .fill(card_fill)
                        .stroke(Stroke::new(
                            1.0,
                            if selected {
                                Color32::from_rgb(100, 145, 225)
                            } else {
                                Color32::from_rgb(48, 54, 66)
                            },
                        ))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let resp = ui.radio(
                                selected,
                                RichText::new(&preset.engine.name).strong().size(13.5),
                            );
                            if resp.clicked() {
                                state.settings_draft.search_engine = preset.engine.clone();
                                state.settings_draft.homepage = preset.homepage.to_owned();
                            }
                            ui.label(
                                RichText::new(preset.specialty)
                                    .size(11.5)
                                    .color(Color32::from_rgb(175, 185, 205)),
                            );
                        });
                    ui.add_space(5.0);
                }

                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .button(
                            RichText::new("  Get Started  ")
                                .size(13.0)
                                .strong()
                                .color(Color32::from_rgb(245, 248, 255)),
                        )
                        .clicked()
                    {
                        let mut saved = state.settings_draft.clone();
                        saved.first_run_complete = true;
                        let target = saved.homepage.clone();
                        actions.push(ChromeAction::SaveSettings(saved));
                        actions.push(ChromeAction::Navigate(target));
                    }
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

    // --- Bookmarks Bar (34px per DESIGN.md, #141211 background, #262321 bottom border) ---
    egui::Panel::top("rustyer_bookmarks_bar")
        .exact_size(34.0)
        .frame(
            Frame::new()
                .fill(Color32::from_rgb(20, 18, 17))
                .inner_margin(Margin::symmetric(10, 4))
                .stroke(Stroke::new(1.0, Color32::from_rgb(38, 35, 33))),
        )
        .show(root_ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let quick_btn = |ui: &mut egui::Ui, icon: Icon, label: &str| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let (ir, _) =
                            ui.allocate_exact_size(Vec2::splat(13.0), egui::Sense::hover());
                        paint_icon(ui.painter(), ir, icon, Color32::from_rgb(175, 170, 168));
                        ui.add(
                            egui::Button::new(
                                RichText::new(label)
                                    .size(12.0)
                                    .color(Color32::from_rgb(175, 170, 168)),
                            )
                            .frame(false),
                        )
                    })
                    .inner
                };

                if quick_btn(ui, Icon::Home, "Home").clicked() {
                    actions.push(ChromeAction::Navigate("about:home".to_owned()));
                }
                if quick_btn(ui, Icon::History, "History").clicked() {
                    toggle_drawer(state, DrawerTab::History, &mut actions);
                }
                if quick_btn(ui, Icon::Download, "Downloads").clicked() {
                    toggle_drawer(state, DrawerTab::Downloads, &mut actions);
                }
                ui.separator();
                for bm in state.bookmarks.iter().take(6) {
                    let label = if bm.title.trim().is_empty() {
                        truncate_label(&bm.url, 18)
                    } else {
                        truncate_label(&bm.title, 18)
                    };
                    if quick_btn(ui, Icon::Bookmark, &label).clicked() {
                        actions.push(ChromeAction::Navigate(bm.url.clone()));
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if quick_btn(ui, Icon::FolderOpen, "All Bookmarks").clicked() {
                        toggle_drawer(state, DrawerTab::Bookmarks, &mut actions);
                    }
                });
            });
        });

    // --- Optional compact GX-style Left Vertical Sidebar (crisp vector icons) ---
    if state.settings_draft.theme.show_sidebar {
        egui::Panel::left("rustyer_gx_sidebar")
            .exact_size(46.0)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgb(20, 18, 17))
                    .inner_margin(Margin::symmetric(6, 10))
                    .stroke(Stroke::new(1.0, Color32::from_rgb(38, 35, 33))),
            )
            .show(root_ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let col = Color32::from_rgb(175, 170, 168);
                    let hov = Color32::from_rgb(41, 37, 35);
                    if icon_button(
                        ui,
                        Icon::Home,
                        17.0,
                        Vec2::splat(34.0),
                        col,
                        hov,
                        is_home_url(snapshot.active_url),
                        accent,
                        "Home / New Tab Hub",
                    )
                    .clicked()
                    {
                        actions.push(ChromeAction::Navigate("about:home".to_owned()));
                    }
                    if icon_button(
                        ui,
                        Icon::Bookmark,
                        17.0,
                        Vec2::splat(34.0),
                        col,
                        hov,
                        state.drawer == Some(DrawerTab::Bookmarks),
                        accent,
                        "Bookmarks",
                    )
                    .clicked()
                    {
                        toggle_drawer(state, DrawerTab::Bookmarks, &mut actions);
                    }
                    if icon_button(
                        ui,
                        Icon::History,
                        17.0,
                        Vec2::splat(34.0),
                        col,
                        hov,
                        state.drawer == Some(DrawerTab::History),
                        accent,
                        "History",
                    )
                    .clicked()
                    {
                        toggle_drawer(state, DrawerTab::History, &mut actions);
                    }
                    if icon_button(
                        ui,
                        Icon::Download,
                        17.0,
                        Vec2::splat(34.0),
                        col,
                        hov,
                        state.drawer == Some(DrawerTab::Downloads),
                        accent,
                        "Downloads",
                    )
                    .clicked()
                    {
                        toggle_drawer(state, DrawerTab::Downloads, &mut actions);
                    }
                    if icon_button(
                        ui,
                        Icon::Settings,
                        17.0,
                        Vec2::splat(34.0),
                        col,
                        hov,
                        state.drawer == Some(DrawerTab::Settings),
                        accent,
                        "Settings & Theme",
                    )
                    .clicked()
                    {
                        toggle_drawer(state, DrawerTab::Settings, &mut actions);
                    }
                });
            });
    }

    // --- Central Opening Hub (Speed Dial) OR Servo WebView viewport ---
    let mut viewport_rect = egui::Rect::NOTHING;
    let blocker_stats = snapshot.blocker_stats;
    let blocker_rule_count = snapshot.blocker_rule_count;
    let show_hub = is_home_url(snapshot.active_url);
    let blit_cb = snapshot.viewport_blit;
    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(Color32::from_rgb(14, 15, 20)))
        .show(root_ui, |ui| {
            let rect = ui.max_rect();
            viewport_rect = rect;
            if show_hub {
                render_opening_hub(
                    ui,
                    rect,
                    state,
                    blocker_stats,
                    blocker_rule_count,
                    accent,
                    &mut actions,
                );
                return;
            }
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
    let overlay_open = state.blocker_popover_open
        || (!state.settings_draft.first_run_complete && !snapshot.private_mode);
    state.pointer_over_chrome = show_hub
        || ctx
            .input(|i| i.pointer.latest_pos())
            .is_some_and(|pos| !viewport_rect.contains(pos))
        || (overlay_open && ctx.is_pointer_over_egui());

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

            ui.label(RichText::new("Appearance & Opening Hub").strong());
            ui.horizontal_wrapped(|ui| {
                for &(name, rgb) in ACCENT_PRESETS {
                    let color = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                    let selected = state.settings_draft.theme.accent_rgb == rgb;
                    let btn = egui::Button::new(
                        RichText::new(if selected { "●" } else { " " })
                            .color(Color32::BLACK)
                            .strong(),
                    )
                    .fill(color)
                    .stroke(Stroke::new(
                        if selected { 2.0 } else { 1.0 },
                        if selected {
                            Color32::WHITE
                        } else {
                            Color32::from_rgb(60, 64, 76)
                        },
                    ))
                    .corner_radius(CornerRadius::same(4))
                    .min_size(Vec2::new(28.0, 24.0));
                    if ui.add(btn).on_hover_text(name).clicked() {
                        state.settings_draft.theme.accent_rgb = rgb;
                    }
                }
            });
            ui.horizontal(|ui| {
                let rgb = &mut state.settings_draft.theme.accent_rgb;
                ui.label(RichText::new("R").size(11.0));
                ui.add(egui::Slider::new(&mut rgb[0], 0..=255).show_value(false));
                ui.label(RichText::new("G").size(11.0));
                ui.add(egui::Slider::new(&mut rgb[1], 0..=255).show_value(false));
                ui.label(RichText::new("B").size(11.0));
                ui.add(egui::Slider::new(&mut rgb[2], 0..=255).show_value(false));
            });
            ui.label(RichText::new("Hub Wallpaper").size(11.0));
            egui::ComboBox::from_id_salt("hub_wallpaper_preset")
                .selected_text(&state.settings_draft.theme.wallpaper)
                .width(ui.available_width())
                .show_ui(ui, |ui| {
                    for &preset in WALLPAPER_PRESETS {
                        let selected = state.settings_draft.theme.wallpaper == preset;
                        if ui.selectable_label(selected, preset).clicked() {
                            state.settings_draft.theme.wallpaper = preset.to_owned();
                        }
                    }
                });
            ui.checkbox(
                &mut state.settings_draft.theme.show_sidebar,
                "Show GX left sidebar",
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
            ui.label(
                RichText::new(
                    "Note: Google may show a reCAPTCHA check in Servo. Bing, DuckDuckGo, Brave Search, and Startpage work without CAPTCHAs.",
                )
                .size(10.5)
                .color(Color32::from_rgb(230, 185, 110)),
            );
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

fn is_home_url(url: &str) -> bool {
    url.is_empty() || url == "about:home" || url == "about:blank"
}

fn toggle_drawer(state: &mut ChromeState, tab: DrawerTab, actions: &mut Vec<ChromeAction>) {
    if state.drawer == Some(tab) {
        state.drawer = None;
    } else {
        state.drawer = Some(tab);
        match tab {
            DrawerTab::History => actions.push(ChromeAction::RequestHistory),
            DrawerTab::Bookmarks => actions.push(ChromeAction::RequestBookmarks),
            DrawerTab::Downloads => actions.push(ChromeAction::RequestDownloads),
            DrawerTab::Settings => {}
        }
    }
}

fn wallpaper_colors(name: &str, accent: Color32) -> (Color32, Color32) {
    match name {
        "Warm Obsidian" => (
            Color32::from_rgb(20, 18, 17),
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 16),
        ),
        "Crimson Void" => (
            Color32::from_rgb(24, 10, 18),
            Color32::from_rgba_unmultiplied(250, 30, 78, 28),
        ),
        "Cyber Horizon" => (
            Color32::from_rgb(10, 18, 28),
            Color32::from_rgba_unmultiplied(0, 229, 255, 24),
        ),
        "Pure Obsidian" => (
            Color32::from_rgb(11, 12, 15),
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 14),
        ),
        "Deep Emerald" => (
            Color32::from_rgb(9, 22, 18),
            Color32::from_rgba_unmultiplied(0, 230, 118, 22),
        ),
        _ => (
            Color32::from_rgb(14, 16, 24),
            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 22),
        ),
    }
}

fn render_opening_hub(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    state: &mut ChromeState,
    blocker_stats: BlockerStats,
    blocker_rule_count: usize,
    accent: Color32,
    actions: &mut Vec<ChromeAction>,
) {
    let (bg, grid_color) = wallpaper_colors(&state.settings_draft.theme.wallpaper, accent);
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::ZERO, bg);

    // Subtle Opera GX cyber-grid background.
    let step = 48.0;
    let mut x = rect.min.x;
    while x < rect.max.x {
        painter.line_segment(
            [egui::pos2(x, rect.min.y), egui::pos2(x, rect.max.y)],
            Stroke::new(1.0, grid_color),
        );
        x += step;
    }
    let mut y = rect.min.y;
    while y < rect.max.y {
        painter.line_segment(
            [egui::pos2(rect.min.x, y), egui::pos2(rect.max.x, y)],
            Stroke::new(1.0, grid_color),
        );
        y += step;
    }

    // Accent glow bar along the top edge of the hub.
    painter.line_segment(
        [rect.left_top(), rect.right_top()],
        Stroke::new(2.0, accent),
    );

    let hub_rect = rect.shrink(28.0);
    ui.scope_builder(egui::UiBuilder::new().max_rect(hub_rect), |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space((hub_rect.height() * 0.08).clamp(16.0, 68.0));
            let (logo_rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), egui::Sense::hover());
            paint_icon(ui.painter(), logo_rect, Icon::Logo, accent);
            ui.add_space(6.0);
            ui.label(
                RichText::new("Rustyer")
                    .size(28.0)
                    .strong()
                    .color(Color32::from_rgb(242, 237, 232)),
            );
            ui.add_space(18.0);

            // Centered Stitch search pill with leading vector Search icon.
            let search_w = (hub_rect.width() * 0.54).clamp(300.0, 600.0);
            Frame::new()
                .fill(Color32::from_rgb(31, 28, 26))
                .stroke(Stroke::new(1.0, Color32::from_rgb(51, 48, 47)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(search_w);
                    ui.horizontal(|ui| {
                        let (sr, _) =
                            ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
                        paint_icon(
                            ui.painter(),
                            sr,
                            Icon::Search,
                            Color32::from_rgb(143, 139, 137),
                        );
                        let resp = ui.add_sized(
                            [search_w - 32.0, 24.0],
                            egui::TextEdit::singleline(&mut state.hub_search_text)
                                .id(egui::Id::unique("rustyer_hub_search"))
                                .frame(Frame::NONE)
                                .hint_text(format!(
                                    "Search with {} or enter address...",
                                    state.settings_draft.search_engine.name
                                )),
                        );
                        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            let query = state.hub_search_text.trim().to_owned();
                            if !query.is_empty() {
                                state.address_text = query.clone();
                                state.hub_search_text.clear();
                                actions.push(ChromeAction::Navigate(query));
                            }
                        }
                    });
                });

            ui.add_space(28.0);

            // Shortcuts Grid (4x2 matching NewTab.html with thin-outline vector icons).
            let tile_sites: &[(Icon, &str, &str)] = &[
                (Icon::Globe, "Bing", "https://www.bing.com"),
                (Icon::Shield, "DuckDuckGo", "https://duckduckgo.com"),
                (Icon::Code, "GitHub", "https://github.com"),
                (Icon::Book, "Wikipedia", "https://en.wikipedia.org"),
                (Icon::Forum, "Reddit", "https://www.reddit.com"),
                (
                    Icon::Terminal,
                    "Hacker News",
                    "https://news.ycombinator.com",
                ),
                (Icon::Code, "Stack Overflow", "https://stackoverflow.com"),
                (Icon::Book, "Docs.rs", "https://docs.rs"),
            ];
            let cols = 4;
            let tile_w = 136.0;
            let tile_h = 78.0;
            let grid_w = cols as f32 * tile_w + (cols - 1) as f32 * 12.0;
            ui.allocate_ui_with_layout(
                Vec2::new(grid_w.min(hub_rect.width()), 190.0),
                Layout::left_to_right(Align::Min).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(12.0, 12.0);
                    for &(icon, name, url) in tile_sites {
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(tile_w, tile_h), egui::Sense::click());
                        let fill = if resp.hovered() {
                            Color32::from_rgb(41, 37, 35)
                        } else {
                            Color32::from_rgb(31, 28, 26)
                        };
                        let stroke = if resp.hovered() {
                            Stroke::new(1.0, accent)
                        } else {
                            Stroke::new(1.0, Color32::from_rgb(51, 48, 47))
                        };
                        ui.painter().rect_filled(rect, 8.0, fill);
                        ui.painter()
                            .rect_stroke(rect, 8.0, stroke, egui::StrokeKind::Inside);
                        let icon_rect = egui::Rect::from_center_size(
                            egui::pos2(rect.center().x, rect.center().y - 12.0),
                            Vec2::splat(20.0),
                        );
                        paint_icon(
                            ui.painter(),
                            icon_rect,
                            icon,
                            if resp.hovered() {
                                accent
                            } else {
                                Color32::from_rgb(242, 237, 232)
                            },
                        );
                        ui.painter().text(
                            egui::pos2(rect.center().x, rect.center().y + 18.0),
                            egui::Align2::CENTER_CENTER,
                            name,
                            egui::FontId::proportional(12.5),
                            Color32::from_rgb(242, 237, 232),
                        );
                        if resp.on_hover_text(url).clicked() {
                            actions.push(ChromeAction::Navigate(url.to_owned()));
                        }
                    }
                },
            );

            ui.add_space(26.0);

            // Privacy Shield HUD & quick Customize button.
            ui.horizontal(|ui| {
                ui.add_space(((hub_rect.width() - 420.0) * 0.5).max(0.0));
                Frame::new()
                    .fill(Color32::from_rgb(22, 25, 33))
                    .stroke(Stroke::new(1.0, accent.gamma_multiply(0.5)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Shield Blocked: {}   |   Rules: {}",
                                    blocker_stats.blocked, blocker_rule_count
                                ))
                                .size(12.0)
                                .color(Color32::from_rgb(205, 214, 230)),
                            );
                            ui.add_space(12.0);
                            if ui
                                .button(
                                    RichText::new("Customize Hub")
                                        .size(12.0)
                                        .strong()
                                        .color(accent),
                                )
                                .clicked()
                            {
                                state.drawer = Some(DrawerTab::Settings);
                            }
                        });
                    });
            });
        });
    });
}

fn scheme_indicator(url: &str) -> (&'static str, Color32) {
    if url.starts_with("https://") {
        ("HTTPS", Color32::from_rgb(76, 175, 125))
    } else if url.starts_with("http://") {
        ("HTTP", Color32::from_rgb(229, 160, 59))
    } else if url.starts_with("about:") {
        ("HOME", Color32::from_rgb(217, 98, 43))
    } else {
        ("URL", Color32::from_rgb(175, 170, 168))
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
