//! Direct2D + DirectWrite drawing helpers, the Geist font and the theme palette.
//! Also the tray glyph and the GDI copy of Geist for the text boxes.

use std::cell::RefCell;

use windows::core::{w, Interface, HSTRING};
use windows::Win32::Foundation::{COLORREF, HANDLE, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, UpdateLayeredWindow, HCURSOR, HICON, ICONINFO, ULW_ALPHA,
};
use windows_numerics::Vector2;

use crate::glass::Glass;

static GEIST: &[u8] = include_bytes!("../assets/Geist-Variable.woff2");

macro_rules! rank_icons {
    ($dir:literal, $($tier:literal)*) => {
        &[$(($tier, include_bytes!(concat!("../assets/ranks/", $dir, stringify!($tier), ".png")) as &[u8])),*]
    };
}

/// Riot's VALORANT rank icons (64 px PNGs) by tier number; 1 and 2 are unused tiers. Riot's
/// artwork, not covered by this project's licence: see assets/ranks/NOTICE.md.
static RANK_ICONS: &[(u32, &[u8])] =
    rank_icons!("", 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27);
/// Riot's League of Legends ranked emblems, which TFT shares, by tier: 1 (Iron) to 10
/// (Challenger). Riot's artwork too.
static LEAGUE_ICONS: &[(u32, &[u8])] = rank_icons!("league/", 1 2 3 4 5 6 7 8 9 10);

/// The PNG of rank icon `id` (`rank::Badge::icon`): a VALORANT tier, or `rank::LEAGUE_ICONS` plus
/// a League tier.
fn rank_png(id: u32) -> Option<&'static [u8]> {
    let (table, key) = match id.checked_sub(accountswitcher::rank::LEAGUE_ICONS) {
        Some(tier) => (LEAGUE_ICONS, tier),
        None => (RANK_ICONS, id),
    };
    table.iter().find(|(t, _)| *t == key).map(|(_, png)| *png)
}

/// Rank icons made for one render target, at the pixel sizes asked for so far. A bitmap belongs
/// to the target that made it, so a new target starts afresh.
#[derive(Default)]
struct Icons {
    wic: Option<IWICImagingFactory>,
    rt: Option<ID2D1RenderTarget>,
    made: Vec<(u32, u32, ID2D1Bitmap)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgb(pub u32);

impl Rgb {
    pub fn f(self, a: f32) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: ((self.0 >> 16) & 0xFF) as f32 / 255.0,
            g: ((self.0 >> 8) & 0xFF) as f32 / 255.0,
            b: (self.0 & 0xFF) as f32 / 255.0,
            a,
        }
    }

    fn lum(self) -> f32 {
        let c = |v: u32| {
            let s = v as f32 / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * c((self.0 >> 16) & 0xFF) + 0.7152 * c((self.0 >> 8) & 0xFF) + 0.0722 * c(self.0 & 0xFF)
    }

    /// The WCAG contrast ratio between two colours (1 to 21).
    pub fn contrast(self, other: Rgb) -> f32 {
        let (a, b) = (self.lum() + 0.05, other.lum() + 0.05);
        a.max(b) / a.min(b)
    }

    pub fn mix(self, other: Rgb, t: f32) -> Rgb {
        let ch =
            |s: u32| -> (f32, f32, f32) { (((s >> 16) & 0xFF) as f32, ((s >> 8) & 0xFF) as f32, (s & 0xFF) as f32) };
        let (a, b) = (ch(self.0), ch(other.0));
        let m = |x: f32, y: f32| (x + (y - x) * t).round().clamp(0.0, 255.0) as u32;
        Rgb((m(a.0, b.0) << 16) | (m(a.1, b.1) << 8) | m(a.2, b.2))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub bg: Rgb,
    /// The window's outline, and the edge of menus and a lifted row.
    pub edge: Rgb,
    /// Rules between groups, and the hairline above the footer.
    pub line: Rgb,
    /// A row or quiet button under the pointer.
    pub hover: Rgb,
    /// Menus and a lifted (dragged) row.
    pub menu: Rgb,
    /// A menu item under the pointer.
    pub menu_hover: Rgb,
    /// Text boxes and drop-down buttons, with their outline.
    pub field: Rgb,
    pub field_line: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub faint: Rgb,
    /// An empty check box's outline.
    pub box_off: Rgb,
    pub accent: Rgb,
    /// The accent as text, and a menu's tick: moved towards white (dark) or black (light) until it
    /// reads at 4.5:1.
    pub accent_text: Rgb,
    /// A ticked box's fill: the accent moved the same way until it stands out at 3:1.
    pub accent_box: Rgb,
    /// The tick on `accent_box`: near-black or white, whichever stands out more.
    pub accent_tick: Rgb,
    pub bad: Rgb,
    /// An error's text, softer than `bad` on its tinted card.
    pub bad_text: Rgb,
    /// The dot beside the account last signed in to.
    pub live: Rgb,
    /// Drawn on glass, where lines and highlights are see-through. How solid they are (1 off glass):
    pub glass: bool,
    /// a row or menu item under the pointer,
    pub wash: f32,
    /// a rule or an outline,
    pub hair: f32,
    /// and a text box's inside.
    pub well: f32,
    /// The corners of rows and buttons.
    pub round: f32,
}

impl Theme {
    pub fn new(dark: bool, accent: Rgb) -> Theme {
        // Keep the system accent but make sure it stands out on the panel background.
        let accent = if dark && accent.lum() < 0.12 {
            accent.mix(Rgb(0xFFFFFF), 0.35)
        } else if !dark && accent.lum() > 0.45 {
            accent.mix(Rgb(0x000000), 0.35)
        } else {
            accent
        };
        // The accent, moved towards white (dark) or black (light) until it stands out at `ratio`.
        let readable = |bg: Rgb, ratio: f32| {
            let toward = if dark { Rgb(0xFFFFFF) } else { Rgb(0x000000) };
            (0..=10).map(|i| accent.mix(toward, i as f32 * 0.08)).find(|c| c.contrast(bg) >= ratio).unwrap_or(toward)
        };
        let tick = |fill: Rgb| {
            let (black, white) = (Rgb(0x0B0B0B), Rgb(0xFFFFFF));
            if fill.contrast(black) >= fill.contrast(white) {
                black
            } else {
                white
            }
        };
        if dark {
            Theme {
                dark,
                accent_text: readable(Rgb(0x111113), 4.5),
                accent_box: readable(Rgb(0x111113), 3.0),
                accent_tick: tick(readable(Rgb(0x111113), 3.0)),
                bg: Rgb(0x111113),
                edge: Rgb(0x2A2A2E),
                line: Rgb(0x222225),
                hover: Rgb(0x1B1B1E),
                menu: Rgb(0x18181B),
                menu_hover: Rgb(0x242428),
                field: Rgb(0x18181B),
                field_line: Rgb(0x2A2A2E),
                text: Rgb(0xFAFAFA),
                muted: Rgb(0xA1A1AA),
                // Quiet but still 4.5:1 on the background, for small labels.
                faint: Rgb(0x82828C),
                box_off: Rgb(0x5C5C66),
                accent,
                bad: Rgb(0xFF8A80),
                bad_text: Rgb(0xF4B4AE),
                live: Rgb(0x4ADE80),
                glass: false,
                wash: 1.0,
                hair: 1.0,
                well: 1.0,
                round: 8.0,
            }
        } else {
            Theme {
                dark,
                accent_text: readable(Rgb(0xFAFAFA), 4.5),
                accent_box: readable(Rgb(0xFAFAFA), 3.0),
                accent_tick: tick(readable(Rgb(0xFAFAFA), 3.0)),
                bg: Rgb(0xFAFAFA),
                edge: Rgb(0xE2E2E6),
                line: Rgb(0xEBEBEE),
                hover: Rgb(0xF0F0F2),
                menu: Rgb(0xFFFFFF),
                menu_hover: Rgb(0xF1F1F3),
                field: Rgb(0xFFFFFF),
                field_line: Rgb(0xE0E0E4),
                text: Rgb(0x18181B),
                muted: Rgb(0x52525B),
                faint: Rgb(0x6B6B74),
                box_off: Rgb(0xA1A1AA),
                accent,
                bad: Rgb(0xC42B1C),
                bad_text: Rgb(0x9F2316),
                live: Rgb(0x16A34A),
                glass: false,
                wash: 1.0,
                hair: 1.0,
                well: 1.0,
                round: 8.0,
            }
        }
    }

    /// The same colours for drawing on glass: small text nearer full strength, as what is behind
    /// shows through, and lines and highlights as thin veils of the text's colour.
    pub fn on_glass(&self) -> Theme {
        let ink = self.muted.mix(self.text, 0.5);
        Theme {
            muted: ink,
            faint: ink,
            edge: self.text,
            line: self.text,
            hover: self.text,
            menu_hover: self.text,
            field: if self.dark { self.text } else { Rgb(0xFFFFFF) },
            field_line: self.text,
            box_off: ink,
            // These are only as strong as they need to be on the theme's own background.
            accent_text: self.accent_text.mix(self.text, if self.dark { 0.65 } else { 0.5 }),
            bad_text: self.bad_text.mix(self.text, 0.3),
            glass: true,
            wash: 0.09,
            hair: 0.14,
            well: if self.dark { 0.07 } else { 0.45 },
            round: 16.0,
            ..*self
        }
    }

    /// How solid an outline is on its way (`k`, 0 to 1) from a quiet one to a coloured one.
    pub fn hair_to(&self, k: f32) -> f32 {
        self.hair + (1.0 - self.hair) * k
    }

    /// The glass itself, in this theme's shade.
    pub fn sheet(&self, radius: f32, frosted: bool) -> Glass {
        let tint = if self.dark { Rgb(0x0C0C0E) } else { self.bg.mix(Rgb(0xFFFFFF), 0.6) };
        Glass { dark: self.dark, radius, tint, frosted }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Font {
    Body,
    BodyMedium,
    Small,
    /// Small, with every digit the same width, so numbers line up in a column.
    Figures,
    Label,
    Tiny,
    /// A view's title.
    Title,
}

impl Font {
    fn spec(self) -> (f32, DWRITE_FONT_WEIGHT) {
        match self {
            Font::Body => (13.0, DWRITE_FONT_WEIGHT_NORMAL),
            Font::BodyMedium => (13.0, DWRITE_FONT_WEIGHT_MEDIUM),
            Font::Small | Font::Figures => (12.0, DWRITE_FONT_WEIGHT_NORMAL),
            Font::Label => (12.0, DWRITE_FONT_WEIGHT_MEDIUM),
            Font::Tiny => (11.5, DWRITE_FONT_WEIGHT_NORMAL),
            Font::Title => (13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD),
        }
    }
    const ALL: [Font; 7] =
        [Font::Body, Font::BodyMedium, Font::Small, Font::Figures, Font::Label, Font::Tiny, Font::Title];
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    collection: Option<IDWriteFontCollection>,
    family: HSTRING,
    formats: Vec<IDWriteTextFormat>,
    /// Tabular figures, for `Font::Figures`.
    figures: Option<IDWriteTypography>,
    /// Round caps for chevrons and check marks.
    round: ID2D1StrokeStyle,
    /// Geist registered with GDI for the native text boxes (None: they use the system font).
    gdi_geist: Option<HANDLE>,
    icons: RefCell<Icons>,
}

impl Drop for Gfx {
    fn drop(&mut self) {
        if let Some(h) = self.gdi_geist.take() {
            unsafe {
                let _ = RemoveFontMemResourceEx(h);
            }
        }
    }
}

impl Gfx {
    pub fn new() -> windows::core::Result<Gfx> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let (collection, ttf) = match load_geist(&dw) {
                Some((c, t)) => (Some(c), t),
                None => (None, Vec::new()),
            };
            let gdi_geist = (!ttf.is_empty())
                .then(|| {
                    let mut count = 0u32;
                    let h = AddFontMemResourceEx(ttf.as_ptr() as *const _, ttf.len() as u32, None, &raw mut count);
                    (!h.is_invalid() && count > 0).then_some(h)
                })
                .flatten();
            let family =
                if collection.is_some() { HSTRING::from("Geist") } else { HSTRING::from("Segoe UI Variable Text") };
            let round = d2d.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    ..Default::default()
                },
                None,
            )?;
            let figures = dw.CreateTypography().ok().filter(|t| {
                let tnum = DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 };
                t.AddFontFeature(tnum).is_ok()
            });
            let mut g = Gfx {
                d2d,
                dw,
                collection,
                family,
                formats: Vec::new(),
                figures,
                round,
                gdi_geist,
                icons: RefCell::default(),
            };
            for f in Font::ALL {
                let tf = g.make_format(f)?;
                g.formats.push(tf);
            }
            Ok(g)
        }
    }

    #[cfg(debug_assertions)]
    pub fn uses_geist(&self) -> bool {
        self.collection.is_some()
    }

    fn make_format(&self, f: Font) -> windows::core::Result<IDWriteTextFormat> {
        let (size, weight) = f.spec();
        unsafe {
            let tf = self.dw.CreateTextFormat(
                &self.family,
                self.collection.as_ref(),
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size,
                w!("en-us"),
            )?;
            tf.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
            Ok(tf)
        }
    }

    pub fn format(&self, f: Font) -> &IDWriteTextFormat {
        // Built in `Font::ALL` order, which is the declaration order.
        &self.formats[f as usize]
    }

    pub fn target(&self, hwnd: HWND, w: u32, h: u32, dpi: f32) -> windows::core::Result<ID2D1HwndRenderTarget> {
        unsafe {
            // Software rendering: the panel is small, and it avoids holding a GPU device (tens of MB).
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };
            let hp = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U { width: w, height: h },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let rt = self.d2d.CreateHwndRenderTarget(&props, &hp)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok(rt)
        }
    }

    /// Whether there is a rank icon `id`.
    pub fn has_rank_icon(id: u32) -> bool {
        rank_png(id).is_some()
    }

    /// Rank icon `id`, `px` pixels square, made for `rt`. Needs COM.
    fn rank_icon(&self, rt: &ID2D1RenderTarget, tier: u32, px: u32) -> Option<ID2D1Bitmap> {
        let png = rank_png(tier)?;
        let mut icons = self.icons.borrow_mut();
        if icons.rt.as_ref() != Some(rt) {
            icons.made.clear();
            icons.rt = Some(rt.clone());
        }
        if let Some((.., b)) = icons.made.iter().find(|(t, p, _)| *t == tier && *p == px) {
            return Some(b.clone());
        }
        unsafe {
            if icons.wic.is_none() {
                icons.wic = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();
            }
            let wic = icons.wic.as_ref()?;
            let stream = wic.CreateStream().ok()?;
            stream.InitializeFromMemory(png).ok()?;
            let frame = wic
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .ok()?
                .GetFrame(0)
                .ok()?;
            // Scaled once to the exact size, so it stays sharp at any display scaling.
            let scaler = wic.CreateBitmapScaler().ok()?;
            scaler.Initialize(&frame, px, px, WICBitmapInterpolationModeHighQualityCubic).ok()?;
            let pbgra = wic.CreateFormatConverter().ok()?;
            pbgra
                .Initialize(
                    &scaler,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;
            let bitmap = rt.CreateBitmapFromWicBitmap(&pbgra, None).ok()?;
            icons.made.push((tier, px, bitmap.clone()));
            Some(bitmap)
        }
    }

    /// Off-screen software target over a WIC bitmap (`--shots`, debug builds only). Needs COM.
    #[cfg(debug_assertions)]
    pub fn bitmap_target(&self, w: u32, h: u32, scale: f32) -> windows::core::Result<(IWICBitmap, ID2D1RenderTarget)> {
        unsafe {
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let bmp = wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnLoad)?;
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                ..Default::default()
            };
            let rt = self.d2d.CreateWicBitmapRenderTarget(&bmp, &props)?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            Ok((bmp, rt))
        }
    }

    /// Lays out `text` in a `w` x `h` box. Measuring and drawing both use this,
    /// so the window is sized to exactly what is drawn.
    fn layout(&self, text: &str, font: Font, w: f32, h: f32) -> Option<IDWriteTextLayout> {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let layout = unsafe { self.dw.CreateTextLayout(&wide, self.format(font), w, h).ok()? };
        if let (Font::Figures, Some(figures)) = (font, &self.figures) {
            let all = DWRITE_TEXT_RANGE { startPosition: 0, length: wide.len() as u32 };
            unsafe {
                let _ = layout.SetTypography(figures, all);
            }
        }
        Some(layout)
    }

    /// Width and height of `text` wrapped to `width` in this font.
    pub fn measure(&self, text: &str, font: Font, width: f32) -> (f32, f32) {
        let mut m = DWRITE_TEXT_METRICS::default();
        match self.layout(text, font, width, 10_000.0) {
            Some(l) if unsafe { l.GetMetrics(&mut m) }.is_ok() => (m.widthIncludingTrailingWhitespace, m.height),
            _ => (0.0, 0.0),
        }
    }

    /// A GDI font of Geist (or the system UI font) `px` pixels tall, for the native text boxes. Grayscale
    /// smoothing, like the Direct2D text around them (ClearType adds colour fringes on dark fields).
    /// The caller deletes it.
    pub fn gdi_font(&self, px: i32) -> HFONT {
        let face = if self.gdi_geist.is_some() { "Geist" } else { "Segoe UI" };
        let mut lf =
            LOGFONTW { lfHeight: -px.max(1), lfWeight: 400, lfQuality: ANTIALIASED_QUALITY, ..Default::default() };
        for (d, s) in lf.lfFaceName.iter_mut().zip(face.encode_utf16()) {
            *d = s;
        }
        unsafe { CreateFontIndirectW(&lf) }
    }

    /// The cycle glyph as a 32-bit tray icon, `size` pixels square, in `color`.
    pub fn glyph_icon(&self, size: i32, color: Rgb) -> Option<HICON> {
        self.icon_from(size, color, None, |rt, brush| self.draw_glyph(rt, brush, 0.0, 0.0, size as f32))
    }

    /// A closed hand, white with a black outline like Windows' own pointers, as a `size` pixel
    /// cursor held at the middle of the hand: shown while an account is dragged.
    pub fn grab_cursor(&self, size: i32) -> Option<HCURSOR> {
        let hotspot = (size as u32 / 2, size as u32 / 2);
        let icon =
            self.icon_from(size, Rgb(0x000000), Some(hotspot), |rt, _| self.draw_grab(rt, 0.0, 0.0, size as f32))?;
        Some(HCURSOR(icon.0))
    }

    /// Draws the closed hand of `grab_cursor`, centred in a `size` square at (`x`, `y`).
    pub fn draw_grab(&self, rt: &ID2D1RenderTarget, x: f32, y: f32, size: f32) {
        let k = size * 0.7 / 15.5;
        let (x, y) = (x + size / 2.0 - 11.5 * k, y + size / 2.0 - 13.25 * k);
        let Some((hand, creases)) = closed_hand(&self.d2d, x, y, k) else { return };
        unsafe {
            let (Ok(white), Ok(ink)) = (
                rt.CreateSolidColorBrush(&Rgb(0xFFFFFF).f(1.0), None),
                rt.CreateSolidColorBrush(&Rgb(0x000000).f(1.0), None),
            ) else {
                return;
            };
            rt.FillGeometry(&hand, &white, None);
            rt.DrawGeometry(&hand, &ink, 1.25 * k, &self.round);
            rt.DrawGeometry(&creases, &ink, 1.25 * k, &self.round);
        }
    }

    /// Draws the cycle glyph (two arcs with arrowheads chasing each other round a dot) in a `size` square at (`x`, `y`).
    pub fn draw_glyph(&self, rt: &ID2D1RenderTarget, brush: &ID2D1Brush, x: f32, y: f32, size: f32) {
        let k = size / 24.0;
        if let Some((arcs, fills)) = cycle_glyph(&self.d2d, x, y, k) {
            unsafe {
                rt.DrawGeometry(&arcs, brush, CYCLE_STROKE * k, &self.round);
                rt.FillGeometry(&fills, brush, None);
            }
        }
    }

    /// Runs `draw` on a transparent `size` x `size` software target and returns it as an icon, or
    /// as a cursor when it has a `hotspot`.
    fn icon_from(
        &self,
        size: i32,
        color: Rgb,
        hotspot: Option<(u32, u32)>,
        draw: impl FnOnce(&ID2D1RenderTarget, &ID2D1Brush),
    ) -> Option<HICON> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(dc), &pixels(size, size), DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let old = SelectObject(dc, bmp.into());
            // Software: a hardware target would load the GPU driver (tens of MB, many threads).
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let mut ok = false;
            if let Ok(rt) = self.d2d.CreateDCRenderTarget(&props) {
                let rc = RECT { left: 0, top: 0, right: size, bottom: size };
                if rt.BindDC(dc, &rc).is_ok() {
                    rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                    rt.BeginDraw();
                    rt.Clear(Some(&D2D1_COLOR_F { r: 0.0, g: 0.0, b: 0.0, a: 0.0 }));
                    if let Ok(brush) = rt.CreateSolidColorBrush(&color.f(1.0), None) {
                        draw(&rt, &brush);
                    }
                    ok = rt.EndDraw(None, None).is_ok();
                }
            }
            SelectObject(dc, old);
            let _ = DeleteDC(dc);
            if !ok {
                let _ = DeleteObject(bmp.into());
                return None;
            }
            let mask = CreateBitmap(size, size, 1, 1, None);
            let (hot_x, hot_y) = hotspot.unwrap_or_default();
            let info = ICONINFO {
                fIcon: hotspot.is_none().into(),
                xHotspot: hot_x,
                yHotspot: hot_y,
                hbmMask: mask,
                hbmColor: bmp,
            };
            let icon = CreateIconIndirect(&info).ok();
            let _ = DeleteObject(bmp.into());
            let _ = DeleteObject(mask.into());
            icon
        }
    }
}

/// Unpacks the embedded Geist WOFF2 and builds a private font collection from it.
/// Also returns the unpacked TrueType bytes, which GDI needs for the text boxes.
fn load_geist(dw: &IDWriteFactory) -> Option<(IDWriteFontCollection, Vec<u8>)> {
    unsafe {
        let f5: IDWriteFactory5 = dw.cast().ok()?;
        let stream =
            f5.UnpackFontFile(DWRITE_CONTAINER_TYPE_WOFF2, GEIST.as_ptr() as *const _, GEIST.len() as u32).ok()?;
        let size = stream.GetFileSize().ok()?;
        let mut frag = std::ptr::null_mut();
        let mut ctx = std::ptr::null_mut();
        stream.ReadFileFragment(&mut frag, 0, size, &mut ctx).ok()?;
        // The loader copies the bytes, so the fragment can be released right after.
        let data = std::slice::from_raw_parts(frag as *const u8, size as usize).to_vec();
        stream.ReleaseFileFragment(ctx);
        let loader = f5.CreateInMemoryFontFileLoader().ok()?;
        f5.RegisterFontFileLoader(&loader).ok()?;
        let file =
            loader.CreateInMemoryFontFileReference(&f5, data.as_ptr() as *const _, data.len() as u32, None).ok()?;
        let builder = f5.CreateFontSetBuilder().ok()?;
        builder.AddFontFile(&file).ok()?;
        let set = builder.CreateFontSet().ok()?;
        let coll = f5.CreateFontCollectionFromFontSet(&set).ok()?;
        Some((coll.cast().ok()?, data))
    }
}

// The cycle glyph on a 24-unit grid: two arcs chasing each other round a dot. scripts/make-icon.ps1
// draws the same shape for the app icon.
// Radius 7.5 and stroke 3 put the ring's edges on whole pixels at 16 and 24 px.
const CYCLE_RADIUS: f32 = 7.5;
const CYCLE_STROKE: f32 = 3.0;
const CYCLE_DOT: f32 = 3.0;
/// Each arc starts at one of these angles (degrees, clockwise from 3 o'clock) and runs this far.
const CYCLE_STARTS: [f32; 2] = [200.0, 20.0];
const CYCLE_SWEEP: f32 = 110.0;
/// Arrowhead: its tip this far ahead of the arc's end, half as wide as this, its base this far back.
const CYCLE_HEAD_LENGTH: f32 = 4.2;
const CYCLE_HEAD_HALF: f32 = 3.9;
const CYCLE_HEAD_BACK: f32 = 0.2;

/// A closed hand seen from the back, on a 24-unit grid scaled by `k` from (`x`, `y`): its outline
/// (four knuckles, the palm, the thumb on the left) and the creases between the fingers.
fn closed_hand(d2d: &ID2D1Factory, x: f32, y: f32, k: f32) -> Option<(ID2D1PathGeometry, ID2D1PathGeometry)> {
    let p = |px: f32, py: f32| Vector2 { X: x + px * k, Y: y + py * k };
    let arc = |to: Vector2, r: f32| D2D1_ARC_SEGMENT {
        point: to,
        size: D2D_SIZE_F { width: r * k, height: r * k },
        rotationAngle: 0.0,
        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
        arcSize: D2D1_ARC_SIZE_SMALL,
    };
    // Each finger: its left edge and the height of its knuckle's centre.
    const FINGERS: [(f32, f32); 4] = [(6.5, 8.5), (9.5, 7.0), (12.5, 7.5), (15.5, 9.0)];
    unsafe {
        let hand = d2d.CreatePathGeometry().ok()?;
        let sink = hand.Open().ok()?;
        sink.BeginFigure(p(6.5, 8.5), D2D1_FIGURE_BEGIN_FILLED);
        for (left, knuckle) in FINGERS {
            sink.AddLine(p(left, knuckle));
            sink.AddArc(&arc(p(left + 3.0, knuckle), 1.5));
        }
        sink.AddLine(p(18.5, 15.0));
        sink.AddArc(&arc(p(12.5, 21.0), 6.0));
        sink.AddLine(p(9.5, 21.0));
        sink.AddArc(&arc(p(4.5, 16.0), 5.0));
        sink.AddLine(p(4.5, 12.5));
        sink.AddArc(&arc(p(6.5, 10.5), 2.0));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close().ok()?;

        let creases = d2d.CreatePathGeometry().ok()?;
        let sink = creases.Open().ok()?;
        for w in FINGERS.windows(2) {
            let (left, knuckle) = w[1];
            sink.BeginFigure(p(left, knuckle.max(w[0].1)), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLine(p(left, 10.0));
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
        sink.Close().ok()?;
        Some((hand, creases))
    }
}

/// The glyph's two arcs (to stroke) and its arrowheads and centre dot (to fill).
fn cycle_glyph(d2d: &ID2D1Factory, x: f32, y: f32, k: f32) -> Option<(ID2D1PathGeometry, ID2D1PathGeometry)> {
    let p = |px: f32, py: f32| Vector2 { X: x + px * k, Y: y + py * k };
    let on = |deg: f32, r: f32| {
        let t = deg.to_radians();
        (12.0 + r * t.cos(), 12.0 + r * t.sin())
    };
    let arc = |to: Vector2, r: f32| D2D1_ARC_SEGMENT {
        point: to,
        size: D2D_SIZE_F { width: r * k, height: r * k },
        rotationAngle: 0.0,
        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
        arcSize: D2D1_ARC_SIZE_SMALL,
    };
    unsafe {
        let arcs = d2d.CreatePathGeometry().ok()?;
        let sink = arcs.Open().ok()?;
        for start in CYCLE_STARTS {
            let (sx, sy) = on(start, CYCLE_RADIUS);
            let (ex, ey) = on(start + CYCLE_SWEEP, CYCLE_RADIUS);
            sink.BeginFigure(p(sx, sy), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&arc(p(ex, ey), CYCLE_RADIUS));
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
        }
        sink.Close().ok()?;

        let fills = d2d.CreatePathGeometry().ok()?;
        let sink = fills.Open().ok()?;
        // Arrowheads at the end of each arc, pointing along it.
        for start in CYCLE_STARTS {
            let end = start + CYCLE_SWEEP;
            let (ex, ey) = on(end, CYCLE_RADIUS);
            let t = end.to_radians();
            let (tx, ty) = (-t.sin(), t.cos());
            let (nx, ny) = (t.cos(), t.sin());
            let (l, w, b) = (CYCLE_HEAD_LENGTH, CYCLE_HEAD_HALF, CYCLE_HEAD_BACK);
            sink.BeginFigure(p(ex + tx * l, ey + ty * l), D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(p(ex + nx * w - tx * b, ey + ny * w - ty * b));
            sink.AddLine(p(ex - nx * w - tx * b, ey - ny * w - ty * b));
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        }
        // Centre dot, as two half circles.
        sink.BeginFigure(p(12.0 - CYCLE_DOT, 12.0), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddArc(&arc(p(12.0 + CYCLE_DOT, 12.0), CYCLE_DOT));
        sink.AddArc(&arc(p(12.0 - CYCLE_DOT, 12.0), CYCLE_DOT));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close().ok()?;
        Some((arcs, fills))
    }
}

/// Small drawing context passed around while painting one frame.
/// Text keeps to its box, and emoji in an account's name show in colour, as elsewhere in Windows.
const TEXT_OPTIONS: D2D1_DRAW_TEXT_OPTIONS =
    D2D1_DRAW_TEXT_OPTIONS(D2D1_DRAW_TEXT_OPTIONS_CLIP.0 | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT.0);

/// A picture drawn in memory and shown in a window with every pixel's own opacity: what a window's
/// soft corners and shadow need. An ordinary window can't have them.
pub struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut [u8; 4],
    pub rt: ID2D1DCRenderTarget,
    pub w: i32,
    pub h: i32,
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

impl Surface {
    pub fn new(g: &Gfx, w: i32, h: i32) -> Option<Surface> {
        unsafe {
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let rt = g.d2d.CreateDCRenderTarget(&props).ok()?;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let Ok(bmp) = CreateDIBSection(Some(dc), &pixels(w, h), DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            let old = SelectObject(dc, bmp.into());
            Some(Surface { dc, bmp, old, bits: bits.cast(), rt, w, h })
        }
    }

    /// Readies `rt` for BeginDraw, on the top `h` rows.
    pub fn begin(&self, h: i32) -> bool {
        let rc = RECT { left: 0, top: 0, right: self.w, bottom: h.clamp(1, self.h) };
        unsafe { self.rt.BindDC(self.dc, &rc) }.is_ok()
    }

    /// Changes its pixels: rows of `w`, blue, green, red and opacity, already multiplied by it.
    pub fn edit(&self, f: impl FnOnce(&mut [[u8; 4]])) {
        // The bitmap holds w x h pixels, and this thread alone draws on it, not in the middle of `f`.
        unsafe {
            let _ = GdiFlush();
            f(std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize));
        }
    }

    /// Shows its top `h` rows in `hwnd`, which moves and sizes to them at the same moment, `alpha` solid.
    pub fn show(&self, hwnd: HWND, at: POINT, h: i32, alpha: u8) {
        let size = SIZE { cx: self.w, cy: h.clamp(1, self.h) };
        let src = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&at),
                Some(&size),
                Some(self.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

/// A w x h picture, top row first, as BGRA bytes.
pub fn pixels(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

pub struct Paint<'a> {
    pub rt: &'a ID2D1RenderTarget,
    pub g: &'a Gfx,
    brush: ID2D1SolidColorBrush,
}

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

impl<'a> Paint<'a> {
    pub fn new(rt: &'a ID2D1RenderTarget, g: &'a Gfx) -> windows::core::Result<Paint<'a>> {
        let brush = unsafe { rt.CreateSolidColorBrush(&Rgb(0).f(1.0), None)? };
        Ok(Paint { rt, g, brush })
    }

    fn color(&self, c: Rgb, a: f32) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c.f(a)) };
        &self.brush
    }

    /// Draws what follows at `opacity`, until `pop_opacity`.
    pub fn push_opacity(&self, opacity: f32) {
        let params = D2D1_LAYER_PARAMETERS {
            contentBounds: D2D_RECT_F { left: -1e6, top: -1e6, right: 1e6, bottom: 1e6 },
            geometricMask: std::mem::ManuallyDrop::new(None),
            maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: windows_numerics::Matrix3x2::identity(),
            opacity,
            opacityBrush: std::mem::ManuallyDrop::new(None),
            layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        unsafe { self.rt.PushLayer(&params, None) };
    }

    /// Draws `px` (rows of `w` pixels, multiplied by their opacity) with its corner at a point in
    /// pixels from the window's own.
    pub fn picture(&self, x: i32, y: i32, w: i32, px: &[[u8; 4]]) {
        let h = px.len() as i32 / w.max(1);
        if w < 1 || h < 1 {
            return;
        }
        unsafe {
            let (mut dpi, mut dy) = (96.0, 96.0);
            self.rt.GetDpi(&mut dpi, &mut dy);
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
            };
            let area = D2D_SIZE_U { width: w as u32, height: h as u32 };
            let k = 96.0 / dpi;
            let to = rect(x as f32 * k, y as f32 * k, w as f32 * k, h as f32 * k);
            if let Ok(bmp) = self.rt.CreateBitmap(area, Some(px.as_ptr() as *const _), w as u32 * 4, &props) {
                self.rt.DrawBitmap(&bmp, Some(&to), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
            }
        }
    }

    pub fn pop_opacity(&self) {
        unsafe { self.rt.PopLayer() };
    }

    /// Rank icon `tier` (`rank::Badge::icon`) in a `size` square at (`x`, `y`), at `opacity`.
    pub fn rank_icon(&self, tier: u32, x: f32, y: f32, size: f32, opacity: f32) {
        let (mut dpi, mut _y) = (96.0, 96.0);
        unsafe { self.rt.GetDpi(&mut dpi, &mut _y) };
        let s = dpi / 96.0;
        let px = (size * s).round().max(1.0) as u32;
        // On whole device pixels, so the pre-scaled icon is copied rather than resampled.
        let (x, y, size) = ((x * s).round() / s, (y * s).round() / s, px as f32 / s);
        if let Some(b) = self.g.rank_icon(self.rt, tier, px) {
            unsafe {
                self.rt.DrawBitmap(
                    &b,
                    Some(&rect(x, y, size, size)),
                    opacity,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    None,
                );
            }
        }
    }

    /// The cycle glyph in a `size` square at (`x`, `y`), as the tray draws it.
    #[cfg(debug_assertions)]
    pub fn glyph(&self, x: f32, y: f32, size: f32, c: Rgb) {
        let brush: ID2D1Brush = self.color(c, 1.0).clone().into();
        self.g.draw_glyph(self.rt, &brush, x, y, size);
    }

    pub fn fill(&self, r: D2D_RECT_F, radius: f32, c: Rgb, a: f32) {
        unsafe {
            if radius > 0.0 {
                let rr = D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius };
                self.rt.FillRoundedRectangle(&rr, self.color(c, a));
            } else {
                self.rt.FillRectangle(&r, self.color(c, a));
            }
        }
    }

    pub fn stroke(&self, r: D2D_RECT_F, radius: f32, c: Rgb, a: f32, width: f32) {
        unsafe {
            let inset = width / 2.0;
            let r = D2D_RECT_F {
                left: r.left + inset,
                top: r.top + inset,
                right: r.right - inset,
                bottom: r.bottom - inset,
            };
            let rr = D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius };
            self.rt.DrawRoundedRectangle(&rr, self.color(c, a), width, None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, c: Rgb, a: f32, width: f32) {
        unsafe {
            self.rt.DrawLine(Vector2 { X: x1, Y: y1 }, Vector2 { X: x2, Y: y2 }, self.color(c, a), width, None);
        }
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, c: Rgb, a: f32) {
        unsafe {
            let e = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: r, radiusY: r };
            self.rt.FillEllipse(&e, self.color(c, a));
        }
    }

    /// A wide, soft shadow under a floating shape (a menu, a lifted row): layers widening by
    /// `blur` in all, offset down `dy`, their opacities adding up to about `strength`.
    pub fn drop_shadow(&self, r: D2D_RECT_F, radius: f32, blur: f32, dy: f32, strength: f32) {
        let n = 8;
        for k in (1..=n).rev() {
            let grow = blur * k as f32 / n as f32;
            let s = D2D_RECT_F {
                left: r.left - grow,
                top: r.top - grow + dy,
                right: r.right + grow,
                bottom: r.bottom + grow + dy,
            };
            self.fill(s, radius + grow, Rgb(0), strength / n as f32);
        }
    }

    /// Open polyline with round caps and joins (chevrons, check marks).
    pub fn polyline(&self, pts: &[(f32, f32)], c: Rgb, width: f32) {
        unsafe {
            let brush = self.color(c, 1.0);
            for w in pts.windows(2) {
                self.rt.DrawLine(
                    Vector2 { X: w[0].0, Y: w[0].1 },
                    Vector2 { X: w[1].0, Y: w[1].1 },
                    brush,
                    width,
                    &self.g.round,
                );
            }
        }
    }

    /// Draws text in a box. Vertical centring is used for single-line labels.
    pub fn text(&self, s: &str, font: Font, r: D2D_RECT_F, c: Rgb, align: Align, vcenter: bool) {
        let Some(layout) = self.g.layout(s, font, r.right - r.left, r.bottom - r.top) else { return };
        unsafe {
            let _ = layout.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = layout.SetParagraphAlignment(if vcenter {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            });
            self.rt.DrawTextLayout(Vector2 { X: r.left, Y: r.top }, &layout, self.color(c, 1.0), TEXT_OPTIONS);
        }
    }
}

impl Paint<'_> {
    /// One vertically centred line in a box, cut short with an ellipsis when it doesn't fit.
    pub fn text_line(&self, s: &str, font: Font, r: D2D_RECT_F, c: Rgb, align: Align) {
        let Some(layout) = self.g.layout(s, font, (r.right - r.left).max(1.0), r.bottom - r.top) else { return };
        unsafe {
            let _ = layout.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            if let Ok(sign) = self.g.dw.CreateEllipsisTrimmingSign(self.g.format(font)) {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = layout.SetTrimming(&trim, &sign);
            }
            let _ = layout.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            self.rt.DrawTextLayout(Vector2 { X: r.left, Y: r.top }, &layout, self.color(c, 1.0), TEXT_OPTIONS);
        }
    }
}
