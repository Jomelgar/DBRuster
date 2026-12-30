use std::sync::Arc;

use eframe::egui::epaint::Shadow;
use eframe::egui::style::WidgetVisuals;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    TextStyle, Visuals,
};
use ferro_core::{DriverKind, ObjectKind};

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub bg: Color32,
    pub panel: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub success: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub editor_bg: Color32,
    pub selection: Color32,
    pub keyword: Color32,
    pub function: Color32,
    pub string: Color32,
    pub number: Color32,
    pub comment: Color32,
    pub operator: Color32,
    pub row_alt: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const fn rgba(hex: u32, alpha: u8) -> Color32 {
    Color32::from_rgba_premultiplied(
        (((hex >> 16) as u8) as u32 * alpha as u32 / 255) as u8,
        (((hex >> 8) as u8) as u32 * alpha as u32 / 255) as u8,
        ((hex as u8) as u32 * alpha as u32 / 255) as u8,
        alpha,
    )
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            dark: true,
            bg: rgb(0x171210),
            panel: rgb(0x1e1814),
            surface: rgb(0x251e19),
            surface_hover: rgb(0x2e2620),
            border: rgb(0x3a2f28),
            border_strong: rgb(0x4e4037),
            text: rgb(0xf3ede4),
            muted: rgb(0xa8998a),
            accent: rgb(0xf2742e),
            accent_soft: rgba(0xf2742e, 46),
            success: rgb(0x6fbf73),
            danger: rgb(0xef5b4c),
            warning: rgb(0xf0b429),
            editor_bg: rgb(0x120e0c),
            selection: rgba(0xf2742e, 80),
            keyword: rgb(0xff9d6b),
            function: rgb(0xffcf5c),
            string: rgb(0xb5d6a1),
            number: rgb(0xf2a17a),
            comment: rgb(0x7a6f63),
            operator: rgb(0xf0a55c),
            row_alt: rgb(0x1c1612),
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            bg: rgb(0xfaf5ee),
            panel: rgb(0xffffff),
            surface: rgb(0xffffff),
            surface_hover: rgb(0xf4ece1),
            border: rgb(0xe6dccd),
            border_strong: rgb(0xd2c4b0),
            text: rgb(0x231a12),
            muted: rgb(0x7a6b5a),
            accent: rgb(0xc2410c),
            accent_soft: rgba(0xc2410c, 36),
            success: rgb(0x4d8c57),
            danger: rgb(0xc6361f),
            warning: rgb(0xb07d12),
            editor_bg: rgb(0xffffff),
            selection: rgba(0xc2410c, 55),
            keyword: rgb(0xc2410c),
            function: rgb(0x8a5a1c),
            string: rgb(0x5c7a3f),
            number: rgb(0xb2491a),
            comment: rgb(0xa89a8a),
            operator: rgb(0xa0652a),
            row_alt: rgb(0xf3ecdf),
        }
    }

    pub fn driver_color(&self, kind: DriverKind) -> Color32 {
        if self.dark {
            match kind {
                DriverKind::Postgres => rgb(0x6ea8fe),
                DriverKind::MySql => rgb(0xf0a04a),
                DriverKind::Sqlite => rgb(0x61affe),
                DriverKind::SqlServer => rgb(0xf87171),
                DriverKind::Mongo => rgb(0x4ade80),
                DriverKind::Redis => rgb(0xff7b72),
            }
        } else {
            match kind {
                DriverKind::Postgres => rgb(0x2563eb),
                DriverKind::MySql => rgb(0xd97706),
                DriverKind::Sqlite => rgb(0x0369a1),
                DriverKind::SqlServer => rgb(0xdc2626),
                DriverKind::Mongo => rgb(0x15803d),
                DriverKind::Redis => rgb(0xd6432f),
            }
        }
    }

    pub fn object_color(&self, kind: ObjectKind) -> Color32 {
        if self.dark {
            match kind {
                ObjectKind::Database => rgb(0xffcb6b),
                ObjectKind::Schema => rgb(0x89ddff),
                ObjectKind::Table => rgb(0x82aaff),
                ObjectKind::View => rgb(0xc792ea),
                ObjectKind::Collection => rgb(0x4ade80),
                ObjectKind::Column => rgb(0x8d97ad),
                ObjectKind::Key => rgb(0xf78c6c),
                ObjectKind::Folder => rgb(0x8d97ad),
                ObjectKind::Function => rgb(0xc792ea),
                ObjectKind::Trigger => rgb(0xffcb6b),
                ObjectKind::Sequence => rgb(0x4ade80),
                ObjectKind::Index => rgb(0x89ddff),
                ObjectKind::Type => rgb(0xf78c6c),
            }
        } else {
            match kind {
                ObjectKind::Database => rgb(0xb45309),
                ObjectKind::Schema => rgb(0x0e7490),
                ObjectKind::Table => rgb(0x2563eb),
                ObjectKind::View => rgb(0x7c3aed),
                ObjectKind::Collection => rgb(0x15803d),
                ObjectKind::Column => rgb(0x5f6b80),
                ObjectKind::Key => rgb(0xc2410c),
                ObjectKind::Folder => rgb(0x5f6b80),
                ObjectKind::Function => rgb(0x7c3aed),
                ObjectKind::Trigger => rgb(0xb45309),
                ObjectKind::Sequence => rgb(0x15803d),
                ObjectKind::Index => rgb(0x0e7490),
                ObjectKind::Type => rgb(0xc2410c),
            }
        }
    }

    pub fn value_color(&self, value: &ferro_core::Value) -> Color32 {
        use ferro_core::Value;
        match value {
            Value::Null => self.muted,
            Value::Bool(_) => {
                if self.dark {
                    rgb(0xc792ea)
                } else {
                    rgb(0x7c3aed)
                }
            }
            Value::Int(_) | Value::UInt(_) | Value::Float(_) | Value::Decimal(_) => {
                if self.dark {
                    rgb(0xf78c6c)
                } else {
                    rgb(0xc2410c)
                }
            }
            Value::Bytes(_) => self.muted,
            _ => self.text,
        }
    }
}

pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "noto".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/NotoSans-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "noto-bold".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/NotoSans-SemiBold.ttf"
        ))),
    );
    fonts.font_data.insert(
        "mono".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/NotoSansMono-Regular.ttf"
        ))),
    );
    fonts.font_data.insert(
        "mono-bold".to_owned(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/fonts/NotoSansMono-Bold.ttf"
        ))),
    );

    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "noto".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "mono".to_owned());
    fonts.families.insert(
        FontFamily::Name("bold".into()),
        vec!["noto-bold".to_owned(), "noto".to_owned()],
    );
    fonts.families.insert(
        FontFamily::Name("mono-bold".into()),
        vec!["mono-bold".to_owned(), "mono".to_owned()],
    );
    ctx.set_fonts(fonts);
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

fn with_widget(
    mut base: WidgetVisuals,
    weak_bg: Color32,
    bg: Color32,
    border: Color32,
    fg: Color32,
) -> WidgetVisuals {
    base.weak_bg_fill = weak_bg;
    base.bg_fill = bg;
    base.bg_stroke = Stroke::new(1.0, border);
    base.fg_stroke = Stroke::new(1.0, fg);
    base.corner_radius = CornerRadius::same(6);
    base.expansion = 0.0;
    base
}

pub fn apply(ctx: &egui::Context, palette: &Palette) {
    let mut visuals = if palette.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.dark_mode = palette.dark;
    visuals.override_text_color = Some(palette.text);
    visuals.panel_fill = palette.panel;
    visuals.window_fill = palette.surface;
    visuals.window_stroke = Stroke::new(1.0, palette.border);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.extreme_bg_color = palette.editor_bg;
    visuals.faint_bg_color = palette.row_alt;
    visuals.hyperlink_color = palette.accent;
    visuals.window_shadow = Shadow {
        offset: [0, 10],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(if palette.dark { 110 } else { 45 }),
    };
    visuals.popup_shadow = Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha(if palette.dark { 100 } else { 40 }),
    };
    visuals.selection.bg_fill = palette.selection;
    visuals.selection.stroke = Stroke::new(1.0, palette.accent);

    visuals.widgets.noninteractive = with_widget(
        visuals.widgets.noninteractive,
        palette.surface,
        palette.surface,
        palette.border,
        palette.text,
    );
    visuals.widgets.inactive = with_widget(
        visuals.widgets.inactive,
        palette.surface,
        palette.surface,
        palette.border,
        palette.text,
    );
    visuals.widgets.hovered = with_widget(
        visuals.widgets.hovered,
        palette.surface_hover,
        palette.surface_hover,
        palette.border_strong,
        palette.text,
    );
    visuals.widgets.active = with_widget(
        visuals.widgets.active,
        palette.accent_soft,
        palette.accent_soft,
        palette.accent,
        palette.text,
    );
    visuals.widgets.open = with_widget(
        visuals.widgets.open,
        palette.surface_hover,
        palette.surface_hover,
        palette.border_strong,
        palette.text,
    );
    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(10.0, 5.0);
        style.spacing.menu_margin = Margin::same(6);
        style.spacing.indent = 16.0;
        style.animation_time = 0.12;
        style.text_styles = [
            (TextStyle::Heading, bold_font(19.0)),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(13.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(11.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            ),
        ]
        .into_iter()
        .collect();
    });
}
