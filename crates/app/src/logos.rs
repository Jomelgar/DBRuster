//! Logos vectoriales de los motores de base de datos.
//!
//! Se dibujan con el pintor de egui para no depender de recursos externos.

use eframe::egui::{
    self, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use ferro_core::DriverKind;

use crate::theme::Palette;

const POSTGRES_BLUE: Color32 = Color32::from_rgb(0x33, 0x67, 0x91);
const MYSQL_ORANGE: Color32 = Color32::from_rgb(0xe0, 0x8a, 0x00);
const SQLITE_BLUE: Color32 = Color32::from_rgb(0x14, 0x8a, 0xd4);
const MSSQL_RED: Color32 = Color32::from_rgb(0xc8, 0x23, 0x2c);
const MONGO_GREEN: Color32 = Color32::from_rgb(0x10, 0xaa, 0x50);
const REDIS_RED: Color32 = Color32::from_rgb(0xd8, 0x38, 0x2d);

fn brand_color(kind: DriverKind) -> Color32 {
    match kind {
        DriverKind::Postgres => POSTGRES_BLUE,
        DriverKind::MySql => MYSQL_ORANGE,
        DriverKind::Sqlite => SQLITE_BLUE,
        DriverKind::SqlServer => MSSQL_RED,
        DriverKind::Mongo => MONGO_GREEN,
        DriverKind::Redis => REDIS_RED,
    }
}

/// Reserva `size x size` y dibuja el logo del motor.
pub fn show(ui: &mut Ui, kind: DriverKind, size: f32, _palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    paint(ui.painter(), rect, kind);
}

/// Dibuja el logo dentro de `rect`.
pub fn paint(painter: &Painter, rect: Rect, kind: DriverKind) {
    let size = rect.width().min(rect.height());
    let tile = Rect::from_center_size(rect.center(), Vec2::splat(size));
    let color = brand_color(kind);
    painter.rect_filled(
        tile,
        CornerRadius::same((size * 0.24).round().clamp(0.0, 255.0) as u8),
        color,
    );
    painter.rect_stroke(
        tile,
        CornerRadius::same((size * 0.24).round().clamp(0.0, 255.0) as u8),
        Stroke::new(1.0, Color32::from_white_alpha(36)),
        StrokeKind::Inside,
    );
    match kind {
        DriverKind::Postgres => paint_postgres(painter, tile, color),
        DriverKind::MySql => paint_mysql(painter, tile),
        DriverKind::Sqlite => paint_sqlite(painter, tile),
        DriverKind::SqlServer => paint_sqlserver(painter, tile),
        DriverKind::Mongo => paint_mongo(painter, tile),
        DriverKind::Redis => paint_redis(painter, tile, color),
    }
}

fn white(alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(255, 255, 255, alpha)
}

fn point(rect: Rect, x: f32, y: f32) -> Pos2 {
    let size = rect.width();
    let center = rect.center();
    Pos2::new(center.x + x * size, center.y + y * size)
}

fn bezier(p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2, steps: usize) -> Vec<Pos2> {
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let u = 1.0 - t;
            Pos2::new(
                u * u * u * p0.x + 3.0 * u * u * t * p1.x + 3.0 * u * t * t * p2.x + t * t * t * p3.x,
                u * u * u * p0.y + 3.0 * u * u * t * p1.y + 3.0 * u * t * t * p2.y + t * t * t * p3.y,
            )
        })
        .collect()
}

fn paint_postgres(painter: &Painter, rect: Rect, tile_color: Color32) {
    let s = rect.width();
    let ink = white(245);
    // Orejas.
    for side in [-1.0_f32, 1.0] {
        painter.circle_filled(point(rect, side * 0.27, -0.02), s * 0.145, ink);
    }
    // Cabeza.
    painter.circle_filled(point(rect, 0.0, -0.05), s * 0.205, ink);
    // Trompa.
    let trunk = bezier(
        point(rect, 0.0, 0.09),
        point(rect, 0.13, 0.18),
        point(rect, 0.10, 0.37),
        point(rect, -0.07, 0.35),
        18,
    );
    painter.add(Shape::line(trunk, Stroke::new(s * 0.085, ink)));
    // Colmillos.
    for side in [-1.0_f32, 1.0] {
        painter.add(Shape::line(
            vec![
                point(rect, side * 0.11, 0.10),
                point(rect, side * 0.15, 0.21),
            ],
            Stroke::new(s * 0.032, ink),
        ));
    }
    // Ojos (color del fondo para contraste).
    for side in [-1.0_f32, 1.0] {
        painter.circle_filled(point(rect, side * 0.085, -0.09), s * 0.024, tile_color);
    }
}

fn paint_mysql(painter: &Painter, rect: Rect) {
    let s = rect.width();
    let ink = white(250);
    // Cuerpo del delfín (curva en S).
    let body = bezier(
        point(rect, -0.26, 0.17),
        point(rect, -0.16, -0.30),
        point(rect, 0.18, -0.32),
        point(rect, 0.28, -0.06),
        26,
    );
    painter.add(Shape::line(body, Stroke::new(s * 0.105, ink)));
    // Cabeza / hocico.
    painter.circle_filled(point(rect, 0.28, -0.06), s * 0.072, ink);
    painter.add(Shape::line(
        vec![point(rect, 0.30, -0.04), point(rect, 0.40, 0.01)],
        Stroke::new(s * 0.048, ink),
    ));
    // Aleta dorsal.
    painter.add(Shape::convex_polygon(
        vec![
            point(rect, 0.00, -0.13),
            point(rect, 0.07, -0.32),
            point(rect, 0.13, -0.11),
        ],
        ink,
        Stroke::NONE,
    ));
    // Cola.
    painter.add(Shape::convex_polygon(
        vec![
            point(rect, -0.26, 0.17),
            point(rect, -0.39, 0.06),
            point(rect, -0.31, 0.25),
        ],
        ink,
        Stroke::NONE,
    ));
    painter.add(Shape::convex_polygon(
        vec![
            point(rect, -0.26, 0.17),
            point(rect, -0.18, 0.33),
            point(rect, -0.33, 0.27),
        ],
        ink,
        Stroke::NONE,
    ));
    // Ojo.
    painter.circle_filled(point(rect, 0.29, -0.08), s * 0.021, MYSQL_ORANGE);
}

fn paint_sqlite(painter: &Painter, rect: Rect) {
    let s = rect.width();
    let ink = white(250);
    // Pluma diagonal.
    let base = point(rect, -0.25, 0.27);
    let tip = point(rect, 0.28, -0.28);
    painter.add(Shape::line(
        vec![base, tip],
        Stroke::new(s * 0.055, ink),
    ));
    // Barbas de la pluma.
    let dir = (tip - base).normalized();
    let normal = Vec2::new(-dir.y, dir.x);
    for i in 1..=6 {
        let t = i as f32 / 7.5;
        let center = base + (tip - base) * t;
        let len = s * (0.06 + 0.11 * (1.0 - t).min(t) * 2.0);
        let side_len = len * if i == 1 || i == 6 { 0.55 } else { 1.0 };
        for side in [-1.0_f32, 1.0] {
            let end = center + dir * (side_len * 0.65) + normal * (side * side_len);
            painter.add(Shape::line(
                vec![center, end],
                Stroke::new(s * 0.04, ink),
            ));
        }
    }
}

fn paint_sqlserver(painter: &Painter, rect: Rect) {
    let s = rect.width();
    let ink = white(250);
    // Tres ondas paralelas (estilo cinta de SQL Server).
    for (idx, y) in [-0.17_f32, 0.0, 0.17].iter().enumerate() {
        let mut points = Vec::new();
        let half_width = if idx == 1 { 0.30 } else { 0.24 };
        for i in 0..=28 {
            let t = i as f32 / 28.0;
            let x = -half_width + t * half_width * 2.0;
            let wave = ((t * std::f32::consts::TAU) + idx as f32 * 0.7).sin() * 0.045;
            points.push(point(rect, x, y + wave));
        }
        painter.add(Shape::line(points, Stroke::new(s * 0.055, ink)));
    }
}

fn paint_mongo(painter: &Painter, rect: Rect) {
    let s = rect.width();
    let ink = white(250);
    // Hoja (lente) con dos curvas.
    let tip = point(rect, 0.0, -0.34);
    let bottom = point(rect, 0.0, 0.20);
    let mut outline = Vec::new();
    let steps = 18;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let width = 0.145 * (t * std::f32::consts::PI).sin();
        outline.push(Pos2::new(tip.x - width * s, tip.y + (bottom.y - tip.y) * t));
    }
    for i in (0..=steps).rev() {
        let t = i as f32 / steps as f32;
        let width = 0.145 * (t * std::f32::consts::PI).sin();
        outline.push(Pos2::new(tip.x + width * s, tip.y + (bottom.y - tip.y) * t));
    }
    painter.add(Shape::convex_polygon(outline, ink, Stroke::NONE));
    // Nervio y tallo.
    painter.add(Shape::line(
        vec![point(rect, 0.0, -0.26), point(rect, 0.0, 0.36)],
        Stroke::new(s * 0.033, MONGO_GREEN),
    ));
}

fn paint_redis(painter: &Painter, rect: Rect, tile_color: Color32) {
    let s = rect.width();
    let ink = white(250);
    let diamond = |cx: f32, cy: f32| {
        vec![
            point(rect, cx, cy - 0.11),
            point(rect, cx + 0.17, cy),
            point(rect, cx, cy + 0.11),
            point(rect, cx - 0.17, cy),
        ]
    };
    // Diamante superior y dos inferiores (pila del logo de Redis).
    for (cx, cy) in [(0.0_f32, 0.06_f32), (-0.14, 0.19), (0.14, 0.19)] {
        painter.add(Shape::convex_polygon(diamond(cx, cy), ink, Stroke::NONE));
    }
    painter.add(Shape::convex_polygon(
        diamond(0.0, -0.14),
        ink,
        Stroke::NONE,
    ));
    // Líneas de separación con el color del fondo.
    let stroke = Stroke::new(s * 0.028, tile_color);
    for offset in [-0.11_f32, 0.11] {
        painter.add(Shape::line(
            vec![
                point(rect, 0.0, 0.06 + offset),
                point(rect, 0.0, -0.14 + offset),
            ],
            stroke,
        ));
    }
    for side in [-1.0_f32, 1.0] {
        painter.add(Shape::line(
            vec![
                point(rect, 0.0, 0.06),
                point(rect, side * 0.14, 0.19),
            ],
            stroke,
        ));
    }
}
