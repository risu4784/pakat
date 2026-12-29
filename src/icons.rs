//! Geometric icons used by Pakat. All button ink follows interaction visuals.
use crate::app::{ACCENT, ON_ACCENT};
use eframe::egui::{self, Color32, Stroke, Vec2};

pub(crate) fn interaction_ink(ui: &egui::Ui, response: &egui::Response) -> Color32 {
    let color = ui.style().interact(response).fg_stroke.color;
    if response.enabled() {
        color
    } else {
        color.gamma_multiply(0.45)
    }
}

pub(crate) fn app_mark(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    lines(
        p,
        vec![
            c + Vec2::new(-5.0, 7.0),
            c + Vec2::new(-5.0, -6.0),
            c + Vec2::new(4.0, -6.0),
            c + Vec2::new(4.0, 1.0),
            c + Vec2::new(-5.0, 1.0),
        ],
        Stroke::new(1.8, color),
    );
}

pub(crate) fn plus(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    for d in [Vec2::new(4.0, 0.0), Vec2::new(0.0, 4.0)] {
        p.line_segment([c - d, c + d], Stroke::new(1.5, color));
    }
}

pub(crate) fn check(p: &egui::Painter, c: egui::Pos2, color: Color32) {
    lines(
        p,
        vec![
            c + Vec2::new(-3.5, 0.0),
            c + Vec2::new(-0.5, 3.0),
            c + Vec2::new(4.0, -3.0),
        ],
        Stroke::new(1.5, color),
    );
}

pub(crate) fn preview_transport(p: &egui::Painter, c: egui::Pos2, playing: bool, color: Color32) {
    if playing {
        for x in [-4.0, 4.0] {
            p.line_segment(
                [c + Vec2::new(x, -8.0), c + Vec2::new(x, 8.0)],
                Stroke::new(4.0, color),
            );
        }
    } else {
        p.add(egui::Shape::convex_polygon(
            vec![
                c + Vec2::new(-5.0, -9.0),
                c + Vec2::new(10.0, 0.0),
                c + Vec2::new(-5.0, 9.0),
            ],
            color,
            Stroke::NONE,
        ));
    }
}

fn lines(p: &egui::Painter, points: Vec<egui::Pos2>, stroke: Stroke) {
    for pair in points.windows(2) {
        p.line_segment([pair[0], pair[1]], stroke);
    }
}

fn closed_lines(p: &egui::Painter, points: Vec<egui::Pos2>, stroke: Stroke) {
    if let (Some(first), Some(last)) = (points.first(), points.last()) {
        p.line_segment([*last, *first], stroke);
    }
    lines(p, points, stroke);
}

#[derive(Clone, Copy)]
pub(crate) enum QueueIcon {
    Up,
    Down,
    Remove,
    Gear,
    Log,
}

pub(crate) fn paint_source_file(p: &egui::Painter, origin: egui::Pos2, color: Color32) {
    let point = |x, y| origin + Vec2::new(x, y);
    let stroke = Stroke::new(1.6, color);
    closed_lines(
        p,
        vec![
            point(0.0, 0.0),
            point(14.0, 0.0),
            point(22.0, 8.0),
            point(22.0, 30.0),
            point(0.0, 30.0),
        ],
        stroke,
    );
    lines(
        p,
        vec![point(14.0, 0.0), point(14.0, 8.0), point(22.0, 8.0)],
        stroke,
    );
    p.add(egui::Shape::convex_polygon(
        vec![point(8.0, 13.0), point(15.0, 17.5), point(8.0, 22.0)],
        color,
        Stroke::NONE,
    ));
}

pub(crate) fn queue_icon_button(
    ui: &mut egui::Ui,
    enabled: bool,
    icon: QueueIcon,
    label: &str,
) -> egui::Response {
    let response = ui
        .add_enabled(enabled, egui::Button::new("").min_size(Vec2::splat(36.0)))
        .on_hover_text(label)
        .on_disabled_hover_text(label);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), label));
    let color = if response.enabled() {
        ui.style().interact(&response).fg_stroke.color
    } else {
        ui.style()
            .interact(&response)
            .fg_stroke
            .color
            .gamma_multiply(0.45)
    };
    let stroke = Stroke::new(1.5, color);
    let center = response.rect.center();
    let painter = ui.painter();
    match icon {
        QueueIcon::Up | QueueIcon::Down => {
            let direction = if matches!(icon, QueueIcon::Up) {
                -1.0
            } else {
                1.0
            };
            let tip = center + Vec2::new(0.0, direction * 5.0);
            painter.line_segment([center - Vec2::new(0.0, direction * 5.0), tip], stroke);
            for side in [-1.0, 1.0] {
                painter.line_segment([tip, center + Vec2::new(side * 4.0, 0.0)], stroke);
            }
        }
        QueueIcon::Remove => {
            for direction in [-1.0, 1.0] {
                let offset = Vec2::new(4.0, direction * 4.0);
                painter.line_segment([center - offset, center + offset], stroke);
            }
        }
        QueueIcon::Gear => {
            painter.circle_stroke(center, 6.0, stroke);
            painter.circle_stroke(center, 2.0, stroke);
            for tooth in 0..8 {
                let angle = tooth as f32 * std::f32::consts::TAU / 8.0;
                let direction = Vec2::angled(angle);
                painter.line_segment([center + direction * 6.0, center + direction * 9.0], stroke);
            }
        }
        QueueIcon::Log => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, Vec2::new(16.0, 14.0)),
                3.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            for y in [-3.0, 1.0, 5.0] {
                painter.line_segment(
                    [center + Vec2::new(-4.0, y), center + Vec2::new(4.0, y)],
                    stroke,
                );
            }
        }
    }
    response
}

#[derive(Clone, Copy)]
pub(crate) enum TransportIcon {
    Reset,
    Previous,
    Play,
    Pause,
    Next,
    Volume,
    Muted,
}

pub(crate) fn transport_button(
    ui: &mut egui::Ui,
    icon: TransportIcon,
    enabled: bool,
    label: &str,
) -> egui::Response {
    let primary = matches!(icon, TransportIcon::Play | TransportIcon::Pause);
    let size = 36.0;
    let button = egui::Button::new("")
        .min_size(Vec2::splat(size))
        .corner_radius(99);
    let button = if primary {
        button.fill(ACCENT)
    } else {
        button.frame_when_inactive(false)
    };
    let response = ui
        .add_enabled(enabled, button)
        .on_hover_text(label)
        .on_disabled_hover_text(label);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, response.enabled(), label));
    let color = if !response.enabled() {
        ui.style()
            .interact(&response)
            .fg_stroke
            .color
            .gamma_multiply(0.45)
    } else if primary {
        ON_ACCENT
    } else {
        ui.style().interact(&response).fg_stroke.color
    };
    let p = ui.painter();
    let c = response.rect.center();
    let stroke = Stroke::new(1.5, color);
    match icon {
        TransportIcon::Play => {
            p.add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(-3.0, -6.0),
                    c + Vec2::new(6.0, 0.0),
                    c + Vec2::new(-3.0, 6.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
        TransportIcon::Pause => {
            for x in [-3.0, 3.0] {
                p.line_segment(
                    [c + Vec2::new(x, -6.0), c + Vec2::new(x, 6.0)],
                    Stroke::new(2.5, color),
                );
            }
        }
        TransportIcon::Previous | TransportIcon::Next => {
            let d = if matches!(icon, TransportIcon::Next) {
                1.0
            } else {
                -1.0
            };
            p.add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(-4.0 * d, -5.0),
                    c + Vec2::new(3.0 * d, 0.0),
                    c + Vec2::new(-4.0 * d, 5.0),
                ],
                color,
                Stroke::NONE,
            ));
            p.line_segment(
                [c + Vec2::new(5.0 * d, -5.0), c + Vec2::new(5.0 * d, 5.0)],
                stroke,
            );
        }
        TransportIcon::Reset => {
            let points = (0..=24)
                .map(|i| {
                    let a = -2.7 + i as f32 * 5.2 / 24.0;
                    c + Vec2::angled(a) * 6.0
                })
                .collect();
            lines(p, points, stroke);
            p.line_segment(
                [c + Vec2::new(-6.0, -7.0), c + Vec2::new(-6.0, -2.0)],
                stroke,
            );
            p.line_segment(
                [c + Vec2::new(-6.0, -2.0), c + Vec2::new(-1.0, -2.0)],
                stroke,
            );
        }
        TransportIcon::Volume | TransportIcon::Muted => {
            p.add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(-6.0, -2.0),
                    c + Vec2::new(-3.0, -2.0),
                    c + Vec2::new(-3.0, 2.0),
                    c + Vec2::new(-6.0, 2.0),
                ],
                color,
                Stroke::NONE,
            ));
            p.add(egui::Shape::convex_polygon(
                vec![
                    c + Vec2::new(-3.0, -2.0),
                    c + Vec2::new(1.0, -6.0),
                    c + Vec2::new(1.0, 6.0),
                    c + Vec2::new(-3.0, 2.0),
                ],
                color,
                Stroke::NONE,
            ));
            if matches!(icon, TransportIcon::Muted) {
                p.line_segment([c + Vec2::new(4.0, -3.0), c + Vec2::new(9.0, 3.0)], stroke);
                p.line_segment([c + Vec2::new(4.0, 3.0), c + Vec2::new(9.0, -3.0)], stroke);
            } else {
                let points = (0..=12)
                    .map(|i| {
                        c + Vec2::new(1.0, 0.0) + Vec2::angled(-0.9 + i as f32 * 1.8 / 12.0) * 7.0
                    })
                    .collect();
                lines(p, points, stroke);
            }
        }
    }
    if response.has_focus() {
        p.rect_stroke(
            response.rect,
            99.0,
            Stroke::new(
                1.5,
                if primary {
                    ON_ACCENT
                } else {
                    ui.visuals().hyperlink_color
                },
            ),
            egui::StrokeKind::Inside,
        );
    }
    response
}
