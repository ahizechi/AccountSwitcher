//! The glass the flyout can be made of, after Apple's Liquid Glass: one sheet over the desktop, which
//! what floats above it (menus and a lifted row) is made of too. Direct2D's own effects can blur
//! and shift a picture but not this, so each pixel is worked out here from what is behind:
//!
//! - The edge is a rounded bevel that bends light as real glass does (Snell's law): what is behind
//!   it shows from further in, folding back on itself just inside the rim.
//! - Behind the middle it is blurred, and its light and dark are squeezed towards the glass's own
//!   shade so text stays readable, while its colours stay strong.
//! - The rim catches a light above and to the left, and a weaker one opposite, in the colour of
//!   what is behind it.
//! - The shadow is deeper over a busy background than a plain one, and takes some of its colour.

use windows::core::{Interface, Result};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows_numerics::Matrix3x2;

use crate::gfx::{Paint, Rgb};

/// How bent its edge is: the bevel's width, and how deep the glass is under it.
const BEVEL: f32 = 15.0;
const DEPTH: f32 = 15.0;
/// How much light bends going into it, and how much more blue does than red.
const INDEX: f32 = 1.5;
const SPREAD: f32 = 0.05;
/// How far behind the middle, and behind the rim, is blurred.
const BLUR: f32 = 5.0;
const RIM_BLUR: f32 = 1.0;
/// Corners a little squarer than a circle's, which run into the sides without a visible join.
const CORNER: f32 = 2.5;
/// How far the shadow reaches.
const SHADOW: f32 = 24.0;
/// Where the light is, as an angle from the right (clockwise, in turns): above, to the left.
const LIGHT: f32 = -0.30;

pub struct Glass {
    pub dark: bool,
    pub radius: f32,
    /// The glass's own shade.
    pub tint: Rgb,
    /// Windows' transparency effects are off: only a hint of what is behind.
    pub frosted: bool,
}

/// What is behind the glass, ready to be bent and blurred: near the rim, and behind the middle.
struct Back {
    near: Pic,
    far: Pic,
}

impl Back {
    fn new(drawn: &Drawn, s: f32) -> Back {
        let half = drawn.half();
        Back { near: half.blurred(RIM_BLUR * s / 2.0), far: half.blurred(BLUR * s / 2.0) }
    }
}

type Px = [f32; 4];

fn mix(a: Px, b: Px, k: f32) -> Px {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
}

fn luma(c: Px) -> f32 {
    0.114 * c[0] + 0.587 * c[1] + 0.299 * c[2]
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// A picture as blue, green and red from 0 to 1 (the fourth number is spare).
struct Pic {
    w: usize,
    h: usize,
    px: Vec<Px>,
}

/// What is drawn behind, as it is: blue, green, red and alpha bytes.
struct Drawn {
    w: usize,
    h: usize,
    px: Vec<[u8; 4]>,
}

impl Drawn {
    /// Half the size, each pixel the average of four.
    fn half(&self) -> Pic {
        let (w, h) = (self.w.div_ceil(2), self.h.div_ceil(2));
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            let a = &self.px[y * 2 * self.w..][..self.w];
            let b = &self.px[(y * 2 + 1).min(self.h - 1) * self.w..][..self.w];
            for x in 0..w {
                let (l, r) = (x * 2, (x * 2 + 1).min(self.w - 1));
                px.push(std::array::from_fn(|i| {
                    (a[l][i] as u16 + a[r][i] as u16 + b[l][i] as u16 + b[r][i] as u16) as f32 / 1020.0
                }));
            }
        }
        Pic { w, h, px }
    }
}

impl Pic {
    /// Blurred by about `sigma` pixels: three passes of a running average, across then down.
    fn blurred(&self, sigma: f32) -> Pic {
        let r = ((((4.0 * sigma * sigma + 1.0).sqrt() - 1.0) / 2.0).round() as usize).max(1);
        let mut a = self.px.clone();
        let mut b = vec![[0.0; 4]; a.len()];
        // Each call blurs the rows and turns the picture on its side, so an even number leaves it upright.
        for _ in 0..3 {
            average(&a, &mut b, self.w, self.h, r);
            average(&b, &mut a, self.h, self.w, r);
        }
        Pic { w: self.w, h: self.h, px: a }
    }

    /// The colour at a point, between pixels.
    #[inline(always)]
    fn at(&self, x: f32, y: f32) -> Px {
        let x = (x - 0.5).clamp(0.0, (self.w - 1) as f32);
        let y = (y - 0.5).clamp(0.0, (self.h - 1) as f32);
        let (x0, y0) = (x as usize, y as usize);
        let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let (a, b) = (&self.px[y0 * self.w..][..self.w], &self.px[y1 * self.w..][..self.w]);
        mix(mix(a[x0], a[x1], fx), mix(b[x0], b[x1], fx), fy)
    }
}

/// `from` (rows of `w`) with each row averaged over `r` pixels either side, into the columns of `to`.
fn average(from: &[Px], to: &mut [Px], w: usize, h: usize, r: usize) {
    let part = 1.0 / (r * 2 + 1) as f32;
    for y in 0..h {
        let row = &from[y * w..][..w];
        let mut sum = row[0].map(|v| v * (r + 1) as f32);
        for i in 1..=r {
            let c = row[i.min(w - 1)];
            for (s, v) in sum.iter_mut().zip(c) {
                *s += v;
            }
        }
        for x in 0..w {
            to[x * h + y] = sum.map(|v| v * part);
            let (inn, out) = (row[(x + r + 1).min(w - 1)], row[x.saturating_sub(r)]);
            for i in 0..4 {
                sum[i] += inn[i] - out[i];
            }
        }
    }
}

/// The outline of the glass.
struct Shape {
    mid: (f32, f32),
    /// Half its size, less the corners.
    flat: (f32, f32),
    radius: f32,
}

impl Shape {
    /// How far inside the outline a point is (negative outside), and which way is out.
    #[inline(always)]
    fn edge(&self, x: f32, y: f32) -> (f32, f32, f32) {
        let (dx, dy) = (x - self.mid.0, y - self.mid.1);
        let (qx, qy) = (dx.abs() - self.flat.0, dy.abs() - self.flat.1);
        if qx <= 0.0 || qy <= 0.0 {
            return if qx > qy { (self.radius - qx, dx.signum(), 0.0) } else { (self.radius - qy, 0.0, dy.signum()) };
        }
        let (px, py) = (qx.powf(CORNER - 1.0), qy.powf(CORNER - 1.0));
        let f = (px * qx + py * qy).powf(1.0 / CORNER);
        let len = (px * px + py * py).sqrt();
        let steep = len / f.powf(CORNER - 1.0);
        ((self.radius - f) / steep, px / len * dx.signum(), py / len * dy.signum())
    }
}

/// A smooth function of depth worked out once, at `n` points from 0 to `to`, and read between them.
struct Table {
    v: Vec<f32>,
    per: f32,
}

impl Table {
    fn new(to: f32, n: usize, f: impl Fn(f32) -> f32) -> Table {
        let per = n as f32 / to;
        Table { v: (0..n + 2).map(|i| f(i as f32 / per)).collect(), per }
    }

    #[inline(always)]
    fn at(&self, x: f32) -> f32 {
        let t = (x * self.per).clamp(0.0, (self.v.len() - 2) as f32);
        let i = t as usize;
        self.v[i] + (self.v[i + 1] - self.v[i]) * (t - i as f32)
    }
}

/// How far in the bevel shifts what is behind it, by depth from its outer edge.
fn bend() -> Table {
    Table::new(BEVEL, 64, |depth| {
        let x = (depth / BEVEL).clamp(0.004, 1.0);
        let u = 1.0 - x;
        let height = (1.0 - u.powi(4)).powf(0.25);
        let slope = u.powi(3) / (1.0 - u.powi(4)).powf(0.75);
        let into = slope.atan();
        let turned = into - (into.sin() / INDEX).asin();
        height.mul_add(0.35, 0.65) * DEPTH * turned.tan()
    })
}

/// Turns what is already drawn at `r` into glass, `fade` of the way (a menu opening). Not while a
/// layer is pushed: Direct2D can't read back what is drawn then.
pub fn draw(p: &Paint, r: D2D_RECT_F, g: &Glass, fade: f32) -> Result<()> {
    unsafe {
        let ctx: ID2D1DeviceContext = p.rt.cast()?;
        let (mut dx, mut dy) = (96.0, 96.0);
        p.rt.GetDpi(&mut dx, &mut dy);
        let s = dx / 96.0;
        let mut at = Matrix3x2::identity();
        p.rt.GetTransform(&mut at);
        let size = p.rt.GetPixelSize();
        let src = D2D_RECT_U {
            left: ((r.left + at.M31 - SHADOW) * s).max(0.0) as u32,
            top: ((r.top + at.M32 - SHADOW) * s).max(0.0) as u32,
            right: (((r.right + at.M31 + SHADOW) * s).max(0.0) as u32).min(size.width),
            bottom: (((r.bottom + at.M32 + SHADOW) * s).max(0.0) as u32).min(size.height),
        };
        if src.right <= src.left + 2 || src.bottom <= src.top + 2 {
            return Ok(());
        }
        let (w, h) = ((src.right - src.left) as usize, (src.bottom - src.top) as usize);
        let area = D2D_SIZE_U { width: w as u32, height: h as u32 };
        let format = D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: format,
            bitmapOptions: D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        let shot = ctx.CreateBitmap(area, None, 0, &props)?;
        shot.CopyFromRenderTarget(None, p.rt, Some(&src))?;
        let m = shot.Map(D2D1_MAP_OPTIONS_READ)?;
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            px.extend_from_slice(std::slice::from_raw_parts(m.bits.add(y * m.pitch as usize).cast::<[u8; 4]>(), w));
        }
        shot.Unmap()?;

        let place = |x: f32, off: f32, from: u32| (x + off) * s - from as f32;
        let (left, top) = (place(r.left, at.M31, src.left), place(r.top, at.M32, src.top));
        let (right, bottom) = (place(r.right, at.M31, src.left), place(r.bottom, at.M32, src.top));
        let mut out = Vec::with_capacity(w * h);
        let drawn = Drawn { w, h, px };
        let back = Back::new(&drawn, s);
        shade(&back, (w, h), 0, (left, top, right, bottom), s, g, |x, y, glass, cover, shadow, dark| {
            let page = drawn.px[y * w + x].map(|v| v as f32 / 255.0);
            // Where it lies past the edge of the panel's own glass, there is only shadow to add to.
            let solid = page[3];
            let c = mix(page, mix(mix(page, shadow, dark), glass, cover), fade);
            out.push(if solid < 1.0 { drawn.px[y * w + x] } else { bytes(c, 1.0, x, y) });
        });

        let props = D2D1_BITMAP_PROPERTIES { pixelFormat: format, dpiX: dx, dpiY: dy };
        let bmp = p.rt.CreateBitmap(area, Some(out.as_ptr() as *const _), area.width * 4, &props)?;
        let (x, y) = (src.left as f32 / s - at.M31, src.top as f32 / s - at.M32);
        let to = D2D_RECT_F { left: x, top: y, right: x + w as f32 / s, bottom: y + h as f32 / s };
        p.rt.DrawBitmap(&bmp, Some(&to), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None);
        Ok(())
    }
}

/// The flyout's sheet of glass, made from a picture of what was on the screen behind it. The picture is
/// kept only in memory, and only while the flyout is open. It covers every place the flyout can reach
/// as its height changes, so a new height needs no new picture.
pub struct Sheet {
    back: Back,
    /// The picture's size in pixels: what is under the sheet, and as far around as its shadow reaches.
    size: (usize, usize),
    /// Pixels per layout unit.
    scale: f32,
    made: Option<Made>,
    shadow: Option<Vec<[u8; 4]>>,
}

/// The glass as last made: for this shade, theme and strength, and this place and height.
struct Made {
    shade: (Rgb, bool, bool),
    at: (usize, usize),
    glass: ID2D1Bitmap,
    /// How much of each pixel the top left corner covers; the others mirror it.
    corner: Vec<u8>,
    side: usize,
}

impl Sheet {
    /// How far past the sheet its shadow reaches, in pixels.
    pub fn around(scale: f32) -> i32 {
        (SHADOW * scale).ceil() as i32
    }

    /// For a sheet anywhere in `r` on the screen. None if the screen can't be read.
    pub fn over(r: RECT, scale: f32) -> Option<Sheet> {
        let m = Sheet::around(scale);
        let (w, h) = (r.right - r.left + m * 2, r.bottom - r.top + m * 2);
        Sheet::from(w as usize, h as usize, scale, screen(r.left - m, r.top - m, w, h)?)
    }

    pub fn from(w: usize, h: usize, scale: f32, px: Vec<[u8; 4]>) -> Option<Sheet> {
        let m = Sheet::around(scale) as usize * 2;
        (w > m && h > m && px.len() == w * h).then(|| Sheet {
            back: Back::new(&Drawn { w, h, px }, scale),
            size: (w, h),
            scale,
            made: None,
            shadow: None,
        })
    }

    /// The shadow around the sheet, when it has changed: a picture with room for it on every side.
    pub fn take_shadow(&mut self) -> Option<Vec<[u8; 4]>> {
        self.shadow.take()
    }

    /// Draws the glass from the top left corner, for a sheet `top` pixels down the picture's column
    /// and `h` pixels high.
    pub fn draw(&mut self, p: &Paint, g: &Glass, top: usize, h: usize) -> Result<()> {
        let (s, m) = (self.scale, Sheet::around(self.scale) as usize);
        let w = self.size.0 - m * 2;
        let top = top.min(self.size.1 - m * 2 - 1);
        let h = h.clamp(1, self.size.1 - m * 2 - top);
        let shade_of = (g.tint, g.dark, g.frosted);
        if !self.made.as_ref().is_some_and(|made| made.shade == shade_of && made.at == (top, h)) {
            let mut sheet = Vec::with_capacity(w * h);
            let mut shadow = Vec::with_capacity(self.size.0 * (h + m * 2));
            let r = (m as f32, m as f32, (m + w) as f32, (m + h) as f32);
            shade(&self.back, (self.size.0, h + m * 2), top, r, s, g, |x, y, glass, cover, under, dark| {
                if x >= m && x < m + w && y >= m && y < m + h {
                    sheet.push(bytes(glass, cover, x, y));
                }
                shadow.push(if dark > 0.0 { bytes(under, dark, x, y) } else { [0; 4] });
            });
            let side = ((g.radius * s).ceil() as usize).min(w / 2).min(h / 2);
            let corner = (0..side * side).map(|i| sheet[i / side * w + i % side][3]).collect();
            let format =
                D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };
            let props = D2D1_BITMAP_PROPERTIES { pixelFormat: format, dpiX: s * 96.0, dpiY: s * 96.0 };
            let area = D2D_SIZE_U { width: w as u32, height: h as u32 };
            let glass = unsafe { p.rt.CreateBitmap(area, Some(sheet.as_ptr() as *const _), w as u32 * 4, &props)? };
            self.made = Some(Made { shade: shade_of, at: (top, h), glass, corner, side });
            self.shadow = Some(shadow);
        }
        if let Some(made) = &self.made {
            let to = D2D_RECT_F { left: 0.0, top: 0.0, right: w as f32 / s, bottom: h as f32 / s };
            unsafe {
                p.rt.DrawBitmap(&made.glass, Some(&to), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None)
            };
        }
        Ok(())
    }

    /// Cuts what was drawn over the glass (`px`, rows of `w`) to its rounded corners: a scrolled row
    /// or a highlight must not stick out past them.
    pub fn trim(&self, px: &mut [[u8; 4]], w: usize) {
        let Some(made) = &self.made else { return };
        let h = made.at.1;
        for (i, &cover) in made.corner.iter().enumerate().filter(|(_, c)| **c < 254) {
            let (x, y) = (i % made.side, i / made.side);
            for at in [y * w + x, y * w + w - 1 - x, (h - 1 - y) * w + x, (h - 1 - y) * w + w - 1 - x] {
                if let Some(c) = px.get_mut(at).filter(|c| c[3] > cover) {
                    let solid = c[3] as u32;
                    *c = c.map(|v| (v as u32 * cover as u32 / solid) as u8);
                }
            }
        }
    }
}

/// What is on the screen now, as BGRA pixels.
fn screen(left: i32, top: i32, w: i32, h: i32) -> Option<Vec<[u8; 4]>> {
    // A test's copy never looks at the user's screen: broad red and blue stripes stand in for it.
    if cfg!(debug_assertions) && accountswitcher::profile::name().is_some() {
        return Some(
            (0..w * h).map(|i| if (i % w) / 60 % 2 == 0 { [40, 40, 220, 255] } else { [220, 60, 40, 255] }).collect(),
        );
    }
    unsafe {
        let from = GetDC(None);
        let dc = CreateCompatibleDC(Some(from));
        let mut bits = std::ptr::null_mut();
        let mut px = None;
        if let Ok(bmp) = CreateDIBSection(Some(dc), &crate::gfx::pixels(w, h), DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, bmp.into());
            if BitBlt(dc, 0, 0, w, h, Some(from), left, top, SRCCOPY).is_ok() {
                let _ = GdiFlush();
                px = Some(std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), (w * h) as usize).to_vec());
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(dc);
        ReleaseDC(None, from);
        px
    }
}

/// Works out the glass at `r` in an area of `size` pixels, which starts `down` pixels down what is
/// `back`, where a layout unit is `s` pixels. Each pixel in turn goes to `put`: where it is, the glass's
/// colour and how much of the pixel it covers, and the shadow's colour and how dark it is there.
fn shade(
    back: &Back,
    size: (usize, usize),
    down: usize,
    r: (f32, f32, f32, f32),
    s: f32,
    g: &Glass,
    mut put: impl FnMut(usize, usize, Px, f32, Px, f32),
) {
    let Back { near, far } = back;
    let down = down as f32 / 2.0;
    let shape = Shape {
        mid: ((r.0 + r.2) / 2.0 / s, (r.1 + r.3) / 2.0 / s),
        flat: ((r.2 - r.0) / 2.0 / s - g.radius, (r.3 - r.1) / 2.0 / s - g.radius),
        radius: g.radius,
    };
    let bends = bend();
    let fall = |soft: f32| Table::new(SHADOW * 2.0, 192, move |d| 2.0 / (1.0 + (1.7 * d / soft).exp()));
    let (falls_wide, falls_tight) = (fall(6.5), fall(0.9));
    let line = Table::new(BEVEL, 256, |d| 0.80 * (-((d - 0.55) / 0.55).powi(2)).exp() + 0.26 * (-d / 2.6).exp());
    let busy = busy(near, down as usize, size.1 / 2);

    // How much of the light and dark behind comes through, and of the colour.
    let (light, colour) = match (g.frosted, g.dark) {
        (true, _) => (0.05, 0.12),
        (_, true) => (0.11, 0.32),
        (_, false) => (0.24, 0.80),
    };
    let tint: Px = [
        (g.tint.0 & 0xFF) as f32 / 255.0,
        ((g.tint.0 >> 8) & 0xFF) as f32 / 255.0,
        ((g.tint.0 >> 16) & 0xFF) as f32 / 255.0,
        0.0,
    ];
    let own = luma(tint);
    let glass = |c: Px| {
        let y = luma(c);
        let base = tint.map(|t| t + (y - own) * light);
        // As much colour as fits without changing its hue.
        let mut k = colour;
        for i in 0..3 {
            let d = c[i] - y;
            let room = if d > 0.0 { 1.0 - base[i] } else { -base[i] };
            if d * k > room.max(0.0) && d > 0.0 || d * k < room.min(0.0) && d < 0.0 {
                k = (room / d).max(0.0);
            }
        }
        std::array::from_fn::<f32, 4, _>(|i| base[i] + (c[i] - y) * k)
    };

    // Only the rows this glass lies over.
    let rows = (down as usize).saturating_sub(2) * far.w..((down as usize + size.1 / 2 + 3) * far.w).min(far.px.len());
    let mut far_glass = Pic { w: far.w, h: far.h, px: vec![[0.0; 4]; far.px.len()] };
    for (to, from) in far_glass.px[rows.clone()].iter_mut().zip(&far.px[rows]) {
        *to = glass(*from);
    }

    let turn = LIGHT * std::f32::consts::TAU;
    let (lx, ly) = (turn.cos(), turn.sin());
    let shine = if g.dark { 0.72 } else { 1.0 };
    let (wide, tight) = if g.dark { (0.34 + 0.26 * busy, 0.30) } else { (0.10 + 0.16 * busy, 0.10) };

    // The flat middle, clear of the bevel and the corners, needs none of the sums for the edge.
    let flat_x = (shape.mid.0 - shape.flat.0, shape.mid.0 + shape.flat.0);
    let flat_y = (r.1 / s + BEVEL, r.3 / s - BEVEL);
    for py in 0..size.1 {
        let y = (py as f32 + 0.5) / s;
        let middle = y >= flat_y.0 && y <= flat_y.1;
        for px in 0..size.0 {
            let x = (px as f32 + 0.5) / s;
            if middle && x >= flat_x.0 && x <= flat_x.1 {
                put(px, py, far_glass.at(x * s / 2.0, y * s / 2.0 + down), 1.0, [0.0; 4], 0.0);
                continue;
            }
            let (depth, nx, ny) = shape.edge(x, y);
            let cover = (depth * s + 0.5).clamp(0.0, 1.0);
            let (hx, hy) = (x * s / 2.0, y * s / 2.0 + down);

            let (mut under, mut dark) = ([0.0; 4], 0.0);
            if cover < 1.0 {
                // Outside: the shadow, wide and low, and a tight one where the glass meets the page.
                let low = -shape.edge(x, y - 4.0).0;
                dark = (wide * falls_wide.at(low) + tight * falls_tight.at(-depth)).min(0.9);
                under = far.at(hx, hy).map(|v| v * 0.25);
            }
            let mut c = [0.0; 4];
            if cover > 0.0 {
                let depth = depth.max(0.0);
                c = if depth < BEVEL {
                    let shift = bends.at(depth) * s / 2.0;
                    let from = |by: f32| (hx - nx * shift * by, hy - ny * shift * by);
                    let deep = smooth(depth / (BEVEL * 0.7));
                    let (fx, fy) = from(1.0);
                    let mut c = far_glass.at(fx, fy);
                    if deep < 1.0 {
                        // Blue bends a little more than red.
                        let (bx, by) = from(1.0 + SPREAD);
                        let (rx, ry) = from(1.0 - SPREAD);
                        let sharp = [near.at(bx, by)[0], near.at(fx, fy)[1], near.at(rx, ry)[2], 0.0];
                        c = mix(glass(sharp), c, deep);
                    }
                    // The rim: a fine line and a soft glow inside it, brightest facing the light.
                    let facing = nx * lx + ny * ly;
                    let lit = 0.22 + 0.78 * if facing > 0.0 { facing } else { -facing * 0.75 }.powf(1.6);
                    let a = shine * lit * line.at(depth);
                    if a > 0.002 {
                        let behind = near.at(fx, fy);
                        let y = luma(behind);
                        c = mix(c, std::array::from_fn(|k| 1.0 + (behind[k] - y) * 0.55), a.min(1.0));
                    }
                    c
                } else {
                    far_glass.at(hx, hy)
                };
            }
            put(px, py, c, cover, under, dark);
        }
    }
}

/// A colour as bytes, multiplied by its opacity. A little noise, less than one step, hides the steps
/// in the soft gradients.
#[inline(always)]
fn bytes(c: Px, a: f32, x: usize, y: usize) -> [u8; 4] {
    let n =
        ((x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77)).wrapping_mul(0xC2B2_AE3D) >> 24;
    let n = n as f32 / 256.0;
    let alpha = (a * 255.0 + n) as u8;
    // No colour may be brighter than its opacity allows.
    let v = c.map(|v| ((v.clamp(0.0, 1.0) * a * 255.0 + n) as u8).min(alpha));
    [v[0], v[1], v[2], alpha]
}

/// How much is going on behind, 0 (one plain colour) to 1, in `rows` rows from `from`.
fn busy(pic: &Pic, from: usize, rows: usize) -> f32 {
    let (a, b) = ((from * pic.w).min(pic.px.len()), ((from + rows) * pic.w).min(pic.px.len()));
    let some = || pic.px[a..b].iter().step_by(7).map(|c| luma(*c));
    let n = some().count().max(1) as f32;
    let mean = some().sum::<f32>() / n;
    (some().map(|y| (y - mean).abs()).sum::<f32>() / n * 7.0).min(1.0)
}
