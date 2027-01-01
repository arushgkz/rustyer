//! Thin-outline vector icons matching the Stitch `Rustyer — Desktop Browser Design System`
//! (`Material Symbols Outlined` visual language: light stroke, geometric clarity, zero external fonts).

use std::f32::consts::{PI, TAU};

use egui::{Color32, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2, pos2, vec2};

/// Available thin-outline icons drawn natively via `egui::Painter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Logo,
    ArrowBack,
    ArrowForward,
    Refresh,
    Close,
    Add,
    Lock,
    Search,
    StarOutline,
    StarFilled,
    Shield,
    Download,
    History,
    Bookmark,
    FolderOpen,
    Settings,
    MoreVert,
    Home,
    Globe,
    Code,
    Forum,
    Book,
    Terminal,
}

/// Draws a clickable icon button with hover/active surface feedback from `DESIGN.md`.
pub fn icon_button(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    btn_size: Vec2,
    color: Color32,
    hover_bg: Color32,
    active: bool,
    accent: Color32,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(btn_size, Sense::click());
    if ui.is_rect_visible(rect) {
        let fill = if active {
            Color32::from_rgb(55, 26, 14) // #371A0E accent-subtle
        } else if resp.hovered() {
            hover_bg
        } else {
            Color32::TRANSPARENT
        };
        if fill != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, 8.0, fill);
        }
        if active {
            ui.painter().rect_stroke(
                rect,
                8.0,
                Stroke::new(1.0, accent),
                egui::StrokeKind::Inside,
            );
        }
        let icon_color = if active {
            accent
        } else if resp.hovered() {
            Color32::from_rgb(242, 237, 232)
        } else {
            color
        };
        paint_icon(
            ui.painter(),
            Rect::from_center_size(rect.center(), Vec2::splat(size)),
            icon,
            icon_color,
        );
    }
    resp.on_hover_text(tooltip)
}

/// Paints a thin-outline vector icon centered inside `rect`.
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.42;
    let w = (rect.width() * 0.085).clamp(1.25, 2.0);
    let s = Stroke::new(w, color);

    match icon {
        Icon::Logo => {
            // Exact 1:1 Rustyer isometric cube mark from Stitch `html/IconsAndLogo.html`
            // (viewBox 0 0 24 24: M12 2.5L20 7v10l-8 4.5L4 17V7l8-4.5z + 3 interior rays).
            let map = |x: f32, y: f32| {
                pos2(
                    rect.min.x + (x / 24.0) * rect.width(),
                    rect.min.y + (y / 24.0) * rect.height(),
                )
            };
            let ls = Stroke::new(w * 1.05, color);
            let outer = vec![
                map(12.0, 2.5),
                map(20.0, 7.0),
                map(20.0, 17.0),
                map(12.0, 21.5),
                map(4.0, 17.0),
                map(4.0, 7.0),
            ];
            painter.add(egui::Shape::closed_line(outer, ls));
            let center = map(12.0, 12.0);
            painter.line_segment([center, map(20.0, 7.5)], ls);
            painter.line_segment([center, map(12.0, 21.5)], ls);
            painter.line_segment([center, map(4.0, 7.5)], ls);
        }
        Icon::ArrowBack => {
            let left = pos2(c.x - r * 0.85, c.y);
            let right = pos2(c.x + r * 0.85, c.y);
            painter.line_segment([left, right], s);
            painter.line_segment([left, pos2(c.x - r * 0.1, c.y - r * 0.65)], s);
            painter.line_segment([left, pos2(c.x - r * 0.1, c.y + r * 0.65)], s);
        }
        Icon::ArrowForward => {
            let left = pos2(c.x - r * 0.85, c.y);
            let right = pos2(c.x + r * 0.85, c.y);
            painter.line_segment([left, right], s);
            painter.line_segment([right, pos2(c.x + r * 0.1, c.y - r * 0.65)], s);
            painter.line_segment([right, pos2(c.x + r * 0.1, c.y + r * 0.65)], s);
        }
        Icon::Refresh => {
            arc_stroke(painter, c, r * 0.8, -0.35 * PI, 1.35 * PI, s);
            let tip = pos2(
                c.x + (-0.35 * PI).cos() * r * 0.8,
                c.y + (-0.35 * PI).sin() * r * 0.8,
            );
            painter.line_segment([tip, tip + vec2(-r * 0.48, -r * 0.08)], s);
            painter.line_segment([tip, tip + vec2(-r * 0.06, -r * 0.48)], s);
        }
        Icon::Close => {
            let d = r * 0.62;
            painter.line_segment([pos2(c.x - d, c.y - d), pos2(c.x + d, c.y + d)], s);
            painter.line_segment([pos2(c.x + d, c.y - d), pos2(c.x - d, c.y + d)], s);
        }
        Icon::Add => {
            let d = r * 0.78;
            painter.line_segment([pos2(c.x - d, c.y), pos2(c.x + d, c.y)], s);
            painter.line_segment([pos2(c.x, c.y - d), pos2(c.x, c.y + d)], s);
        }
        Icon::Lock => {
            let body = Rect::from_center_size(pos2(c.x, c.y + r * 0.25), vec2(r * 1.3, r * 1.0));
            painter.rect_stroke(body, 2.0, s, egui::StrokeKind::Middle);
            arc_stroke(painter, pos2(c.x, c.y - r * 0.2), r * 0.42, PI, 2.0 * PI, s);
        }
        Icon::Search => {
            let cc = pos2(c.x - r * 0.16, c.y - r * 0.16);
            painter.circle_stroke(cc, r * 0.56, s);
            painter.line_segment(
                [
                    pos2(cc.x + r * 0.4, cc.y + r * 0.4),
                    pos2(c.x + r * 0.85, c.y + r * 0.85),
                ],
                s,
            );
        }
        Icon::StarOutline => {
            let pts = star_points(c, r * 0.92, r * 0.42);
            painter.add(egui::Shape::closed_line(pts, s));
        }
        Icon::StarFilled => {
            let pts = star_points(c, r * 0.92, r * 0.42);
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Shield => {
            let pts = vec![
                pos2(c.x, c.y - r * 0.92),
                pos2(c.x + r * 0.78, c.y - r * 0.55),
                pos2(c.x + r * 0.68, c.y + r * 0.22),
                pos2(c.x, c.y + r * 0.95),
                pos2(c.x - r * 0.68, c.y + r * 0.22),
                pos2(c.x - r * 0.78, c.y - r * 0.55),
            ];
            painter.add(egui::Shape::closed_line(pts, s));
        }
        Icon::Download => {
            painter.line_segment([pos2(c.x, c.y - r * 0.8), pos2(c.x, c.y + r * 0.35)], s);
            painter.line_segment(
                [
                    pos2(c.x, c.y + r * 0.35),
                    pos2(c.x - r * 0.45, c.y - r * 0.08),
                ],
                s,
            );
            painter.line_segment(
                [
                    pos2(c.x, c.y + r * 0.35),
                    pos2(c.x + r * 0.45, c.y - r * 0.08),
                ],
                s,
            );
            let y = c.y + r * 0.75;
            painter.line_segment([pos2(c.x - r * 0.75, y), pos2(c.x + r * 0.75, y)], s);
        }
        Icon::History => {
            arc_stroke(painter, c, r * 0.78, -0.75 * PI, 1.05 * PI, s);
            painter.line_segment([c, pos2(c.x, c.y - r * 0.42)], s);
            painter.line_segment([c, pos2(c.x + r * 0.32, c.y + r * 0.2)], s);
        }
        Icon::Bookmark => {
            let pts = vec![
                pos2(c.x - r * 0.58, c.y - r * 0.85),
                pos2(c.x + r * 0.58, c.y - r * 0.85),
                pos2(c.x + r * 0.58, c.y + r * 0.85),
                pos2(c.x, c.y + r * 0.4),
                pos2(c.x - r * 0.58, c.y + r * 0.85),
            ];
            painter.add(egui::Shape::closed_line(pts, s));
        }
        Icon::FolderOpen => {
            let pts = vec![
                pos2(c.x - r * 0.85, c.y - r * 0.55),
                pos2(c.x - r * 0.15, c.y - r * 0.55),
                pos2(c.x + r * 0.05, c.y - r * 0.3),
                pos2(c.x + r * 0.85, c.y - r * 0.3),
                pos2(c.x + r * 0.85, c.y + r * 0.65),
                pos2(c.x - r * 0.85, c.y + r * 0.65),
            ];
            painter.add(egui::Shape::closed_line(pts, s));
        }
        Icon::Settings => {
            painter.circle_stroke(c, r * 0.45, s);
            for i in 0..8 {
                let a = (i as f32) * (TAU / 8.0);
                let p0 = pos2(c.x + a.cos() * r * 0.62, c.y + a.sin() * r * 0.62);
                let p1 = pos2(c.x + a.cos() * r * 0.92, c.y + a.sin() * r * 0.92);
                painter.line_segment([p0, p1], s);
            }
        }
        Icon::MoreVert => {
            for dy in [-r * 0.55, 0.0, r * 0.55] {
                painter.circle_filled(pos2(c.x, c.y + dy), w * 0.85, color);
            }
        }
        Icon::Home => {
            let roof = vec![
                pos2(c.x - r * 0.88, c.y),
                pos2(c.x, c.y - r * 0.82),
                pos2(c.x + r * 0.88, c.y),
            ];
            painter.add(egui::Shape::line(roof, s));
            let base = vec![
                pos2(c.x - r * 0.62, c.y - r * 0.12),
                pos2(c.x - r * 0.62, c.y + r * 0.78),
                pos2(c.x + r * 0.62, c.y + r * 0.78),
                pos2(c.x + r * 0.62, c.y - r * 0.12),
            ];
            painter.add(egui::Shape::line(base, s));
        }
        Icon::Globe => {
            painter.circle_stroke(c, r * 0.82, s);
            painter.line_segment([pos2(c.x - r * 0.82, c.y), pos2(c.x + r * 0.82, c.y)], s);
            painter.line_segment([pos2(c.x, c.y - r * 0.82), pos2(c.x, c.y + r * 0.82)], s);
        }
        Icon::Code => {
            painter.line_segment(
                [
                    pos2(c.x - r * 0.35, c.y - r * 0.5),
                    pos2(c.x - r * 0.85, c.y),
                ],
                s,
            );
            painter.line_segment(
                [
                    pos2(c.x - r * 0.85, c.y),
                    pos2(c.x - r * 0.35, c.y + r * 0.5),
                ],
                s,
            );
            painter.line_segment(
                [
                    pos2(c.x + r * 0.35, c.y - r * 0.5),
                    pos2(c.x + r * 0.85, c.y),
                ],
                s,
            );
            painter.line_segment(
                [
                    pos2(c.x + r * 0.85, c.y),
                    pos2(c.x + r * 0.35, c.y + r * 0.5),
                ],
                s,
            );
        }
        Icon::Forum => {
            let box_rect =
                Rect::from_center_size(pos2(c.x, c.y - r * 0.12), vec2(r * 1.5, r * 1.1));
            painter.rect_stroke(box_rect, 2.5, s, egui::StrokeKind::Middle);
            painter.line_segment(
                [
                    pos2(c.x - r * 0.35, c.y + r * 0.42),
                    pos2(c.x - r * 0.58, c.y + r * 0.82),
                ],
                s,
            );
        }
        Icon::Book => {
            let box_rect = Rect::from_center_size(c, vec2(r * 1.45, r * 1.55));
            painter.rect_stroke(box_rect, 2.0, s, egui::StrokeKind::Middle);
            painter.line_segment([pos2(c.x, box_rect.top()), pos2(c.x, box_rect.bottom())], s);
        }
        Icon::Terminal => {
            let box_rect = Rect::from_center_size(c, vec2(r * 1.6, r * 1.25));
            painter.rect_stroke(box_rect, 2.5, s, egui::StrokeKind::Middle);
            painter.line_segment(
                [
                    pos2(c.x - r * 0.42, c.y - r * 0.2),
                    pos2(c.x - r * 0.12, c.y),
                ],
                s,
            );
            painter.line_segment(
                [
                    pos2(c.x - r * 0.12, c.y),
                    pos2(c.x - r * 0.42, c.y + r * 0.2),
                ],
                s,
            );
            painter.line_segment(
                [
                    pos2(c.x + r * 0.05, c.y + r * 0.2),
                    pos2(c.x + r * 0.42, c.y + r * 0.2),
                ],
                s,
            );
        }
    }
}

fn arc_stroke(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    start: f32,
    end: f32,
    stroke: Stroke,
) {
    let steps = 20;
    let pts: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let a = start + (end - start) * t;
            pos2(center.x + a.cos() * radius, center.y + a.sin() * radius)
        })
        .collect();
    painter.add(egui::Shape::line(pts, stroke));
}

fn star_points(center: Pos2, outer_r: f32, inner_r: f32) -> Vec<Pos2> {
    (0..10)
        .map(|i| {
            let r = if i % 2 == 0 { outer_r } else { inner_r };
            let a = (i as f32) * (TAU / 10.0) - PI / 2.0;
            pos2(center.x + a.cos() * r, center.y + a.sin() * r)
        })
        .collect()
}
