//! Iconos vectoriales dibujados con el pintor de egui.
//!
//! No dependen de fuentes ni de glifos Unicode, así que se ven igual en Linux y Windows.

use eframe::egui::{
    self, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Ui,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    MenuFile,
    MenuEdit,
    MenuView,
    MenuNavigator,
    MenuSql,
    MenuResults,
    MenuTools,
    MenuHelp,
    NewConnection,
    NewQuery,
    Execute,
    ExecuteSelection,
    Stop,
    Refresh,
    Export,
    Copy,
    Keyboard,
    Theme,
    Edit,
    Delete,
    Table,
}

pub fn paint(ui: &Ui, rect: Rect, icon: Icon, color: Color32) {
    let painter = ui.painter();
    let size = rect.width().min(rect.height()).max(1.0);
    let origin = rect.center() - egui::vec2(size * 0.5, size * 0.5);
    let s = size / 16.0;
    let p = |x: f32, y: f32| Pos2::new(origin.x + x * s, origin.y + y * s);
    let stroke = Stroke::new((1.45 * s).max(1.0), color);
    let thin = Stroke::new((1.05 * s).max(0.8), color);

    match icon {
        Icon::MenuFile => {
            painter.rect_stroke(
                Rect::from_min_max(p(3.5, 2.0), p(12.5, 14.0)),
                CornerRadius::same((1.5 * s) as u8),
                stroke,
                StrokeKind::Inside,
            );
            line(painter, &[p(6.0, 5.5), p(10.0, 5.5)], thin);
            line(painter, &[p(6.0, 8.2), p(10.0, 8.2)], thin);
            line(painter, &[p(6.0, 10.9), p(8.6, 10.9)], thin);
        }
        Icon::MenuEdit | Icon::Edit => {
            painter.add(Shape::closed_line(
                vec![
                    p(3.0, 13.0),
                    p(4.1, 9.2),
                    p(10.6, 2.5),
                    p(13.5, 5.4),
                    p(6.8, 11.9),
                ],
                stroke,
            ));
            line(painter, &[p(4.1, 9.2), p(6.8, 11.9)], thin);
        }
        Icon::MenuView => {
            let top: Vec<Pos2> = (0..=14)
                .map(|i| {
                    let t = i as f32 / 14.0;
                    let x = 2.5 + t * 11.0;
                    let y = 8.0 - (std::f32::consts::PI * t).sin() * 4.0;
                    p(x, y)
                })
                .collect();
            let bottom: Vec<Pos2> = (0..=14)
                .map(|i| {
                    let t = i as f32 / 14.0;
                    let x = 13.5 - t * 11.0;
                    let y = 8.0 + (std::f32::consts::PI * t).sin() * 4.0;
                    p(x, y)
                })
                .collect();
            line(painter, &top, stroke);
            line(painter, &bottom, stroke);
            painter.circle_filled(p(8.0, 8.0), 1.9 * s, color);
        }
        Icon::MenuNavigator => {
            painter.rect_stroke(
                Rect::from_min_max(p(6.0, 1.8), p(10.0, 5.0)),
                CornerRadius::same((1.0 * s) as u8),
                stroke,
                StrokeKind::Inside,
            );
            painter.rect_stroke(
                Rect::from_min_max(p(1.8, 11.0), p(5.8, 14.2)),
                CornerRadius::same((1.0 * s) as u8),
                stroke,
                StrokeKind::Inside,
            );
            painter.rect_stroke(
                Rect::from_min_max(p(10.2, 11.0), p(14.2, 14.2)),
                CornerRadius::same((1.0 * s) as u8),
                stroke,
                StrokeKind::Inside,
            );
            line(painter, &[p(8.0, 5.0), p(8.0, 8.0)], thin);
            line(painter, &[p(3.8, 11.0), p(3.8, 8.0), p(12.2, 8.0), p(12.2, 11.0)], thin);
        }
        Icon::MenuSql => {
            line(painter, &[p(6.2, 4.0), p(2.5, 8.0), p(6.2, 12.0)], stroke);
            line(painter, &[p(9.8, 4.0), p(13.5, 8.0), p(9.8, 12.0)], stroke);
        }
        Icon::MenuResults | Icon::Table => {
            painter.rect_stroke(
                Rect::from_min_max(p(2.2, 2.8), p(13.8, 13.8)),
                CornerRadius::same((1.2 * s) as u8),
                stroke,
                StrokeKind::Inside,
            );
            line(painter, &[p(2.2, 6.2), p(13.8, 6.2)], thin);
            line(painter, &[p(2.2, 9.9), p(13.8, 9.9)], thin);
            line(painter, &[p(6.4, 2.8), p(6.4, 13.8)], thin);
            line(painter, &[p(10.4, 2.8), p(10.4, 13.8)], thin);
        }
        Icon::MenuTools => {
            painter.circle_stroke(p(8.0, 8.0), 2.5 * s, stroke);
            painter.circle_stroke(p(8.0, 8.0), 5.6 * s, thin);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                painter.circle_filled(
                    p(8.0 + a.cos() * 5.6, 8.0 + a.sin() * 5.6),
                    1.0 * s,
                    color,
                );
            }
        }
        Icon::MenuHelp => {
            painter.circle_stroke(p(8.0, 8.0), 5.8 * s, stroke);
            line(
                painter,
                &[
                    p(5.8, 6.4),
                    p(6.5, 5.2),
                    p(8.0, 4.8),
                    p(9.5, 5.2),
                    p(10.2, 6.4),
                    p(9.6, 7.8),
                    p(8.0, 8.8),
                    p(8.0, 10.4),
                ],
                stroke,
            );
            painter.circle_filled(p(8.0, 12.4), 0.95 * s, color);
        }
        Icon::NewConnection => {
            line(painter, &[p(5.4, 2.0), p(5.4, 4.8)], stroke);
            line(painter, &[p(10.6, 2.0), p(10.6, 4.8)], stroke);
            painter.rect_stroke(
                Rect::from_min_max(p(3.6, 4.8), p(12.4, 9.2)),
                CornerRadius::same((1.8 * s) as u8),
                stroke,
                StrokeKind::Inside,
            );
            line(painter, &[p(8.0, 9.2), p(8.0, 12.2)], stroke);
            line(painter, &[p(5.2, 12.2), p(10.8, 12.2)], stroke);
        }
        Icon::NewQuery => {
            painter.rect_stroke(
                Rect::from_min_max(p(2.8, 2.2), p(11.8, 13.8)),
                CornerRadius::same((1.2 * s) as u8),
                stroke,
                StrokeKind::Inside,
            );
            line(painter, &[p(5.2, 6.0), p(9.4, 6.0)], thin);
            line(painter, &[p(5.2, 8.6), p(7.6, 8.6)], thin);
            painter.circle_stroke(p(11.6, 11.4), 2.4 * s, stroke);
            line(painter, &[p(11.6, 10.0), p(11.6, 12.8)], stroke);
            line(painter, &[p(10.2, 11.4), p(13.0, 11.4)], stroke);
        }
        Icon::Execute => {
            painter.add(Shape::convex_polygon(
                vec![p(4.2, 2.6), p(13.0, 8.0), p(4.2, 13.4)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::ExecuteSelection => {
            painter.add(Shape::convex_polygon(
                vec![p(2.4, 3.0), p(8.2, 8.0), p(2.4, 13.0)],
                color,
                Stroke::NONE,
            ));
            line(painter, &[p(10.2, 4.2), p(14.0, 4.2)], thin);
            line(painter, &[p(10.2, 8.0), p(14.0, 8.0)], thin);
            line(painter, &[p(10.2, 11.8), p(14.0, 11.8)], thin);
        }
        Icon::Stop => {
            painter.rect_filled(
                Rect::from_min_max(p(3.8, 3.8), p(12.2, 12.2)),
                CornerRadius::same((1.0 * s) as u8),
                color,
            );
        }
        Icon::Refresh => {
            let start = -0.55_f32;
            let end = start + 4.9;
            let pts: Vec<Pos2> = (0..=28)
                .map(|i| {
                    let a = start + (end - start) * i as f32 / 28.0;
                    p(8.0 + 5.2 * a.cos(), 8.0 + 5.2 * a.sin())
                })
                .collect();
            line(painter, &pts, stroke);
            let tangent = egui::vec2(-end.sin(), end.cos()) * 2.2;
            let normal = egui::vec2(-tangent.y, tangent.x);
            let tip = *pts.last().unwrap();
            line(painter, &[tip - tangent + normal, tip, tip - tangent - normal], stroke);
        }
        Icon::Export => {
            line(painter, &[p(8.0, 12.2), p(8.0, 2.4)], stroke);
            line(painter, &[p(4.8, 5.6), p(8.0, 2.4), p(11.2, 5.6)], stroke);
            line(
                painter,
                &[p(2.8, 9.8), p(2.8, 13.6), p(13.2, 13.6), p(13.2, 9.8)],
                stroke,
            );
        }
        Icon::Copy => {
            painter.rect_stroke(
                Rect::from_min_max(p(5.4, 5.0), p(13.6, 13.6)),
                CornerRadius::same((1.2 * s) as u8),
                thin,
                StrokeKind::Inside,
            );
            painter.rect_filled(
                Rect::from_min_max(p(2.4, 2.4), p(10.6, 10.6)),
                CornerRadius::same((1.2 * s) as u8),
                color,
            );
            painter.rect_stroke(
                Rect::from_min_max(p(2.4, 2.4), p(10.6, 10.6)),
                CornerRadius::same((1.2 * s) as u8),
                stroke,
                StrokeKind::Inside,
            );
        }
        Icon::Keyboard => {
            painter.rect_stroke(
                Rect::from_min_max(p(1.8, 3.8), p(14.2, 12.2)),
                CornerRadius::same((1.4 * s) as u8),
                stroke,
                StrokeKind::Inside,
            );
            for x in [4.5, 7.2, 9.9, 12.1] {
                painter.circle_filled(p(x, 6.4), 0.8 * s, color);
            }
            for x in [4.5, 7.2, 9.9] {
                painter.circle_filled(p(x, 8.8), 0.8 * s, color);
            }
            line(painter, &[p(6.4, 10.8), p(9.6, 10.8)], thin);
        }
        Icon::Theme => {
            painter.circle_stroke(p(8.0, 8.0), 2.4 * s, stroke);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                line(
                    painter,
                    &[
                        p(8.0 + a.cos() * 4.4, 8.0 + a.sin() * 4.4),
                        p(8.0 + a.cos() * 6.4, 8.0 + a.sin() * 6.4),
                    ],
                    thin,
                );
            }
        }
        Icon::Delete => {
            line(painter, &[p(2.8, 4.4), p(13.2, 4.4)], stroke);
            line(painter, &[p(6.0, 4.4), p(6.6, 2.4), p(9.4, 2.4), p(10.0, 4.4)], thin);
            line(painter, &[p(4.4, 4.4), p(5.2, 13.6), p(10.8, 13.6), p(11.6, 4.4)], stroke);
            line(painter, &[p(6.8, 6.8), p(7.1, 11.4)], thin);
            line(painter, &[p(9.2, 6.8), p(8.9, 11.4)], thin);
        }
    }
}

fn line(painter: &Painter, points: &[Pos2], stroke: Stroke) {
    painter.add(Shape::line(points.to_vec(), stroke));
}
