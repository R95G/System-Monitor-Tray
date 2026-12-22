//! Anti-aliased software rasteriser based on signed distance functions.
//! Draws the overlay card and the tray icon without GDI+ or Direct2D.
//!
//! Blends mix the alpha channel, so a frame can be written into a 32-bit DIB
//! and handed to UpdateLayeredWindow with per-pixel transparency. Colors are
//! premultiplied 0xAARRGGBB (opaque colors are 0xFFRRGGBB).


/// An 0xAARRGGBB pixel buffer (the memory layout of a 32-bit top-down DIB).
pub struct Canvas<'a> {
    pub w: i32,
    pub h: i32,
    pub px: &'a mut [u32],
}

/// Pixel coverage for a signed distance measured from the pixel centre.
fn cov(d: f32) -> f32 {
    (0.5 - d).clamp(0.0, 1.0)
}

impl Canvas<'_> {
    pub fn clear(&mut self, c: u32) {
        self.px.fill(c);
    }

    fn blend(&mut self, i: usize, c: u32, a: f32) {
        if a <= 0.0 {
            return;
        }
        if a >= 1.0 {
            self.px[i] = c;
            return;
        }
        let a = (a * 256.0) as u32;
        let d = self.px[i];
        let mix = |s: u32| ((((c >> s) & 255) * a + ((d >> s) & 255) * (256 - a)) >> 8) << s;
        self.px[i] = mix(24) | mix(16) | mix(8) | mix(0);
    }

    /// Fills the shape described by `sd` (coordinates relative to `cx`,`cy`)
    /// inside the box of half-extents `hx`,`hy`.
    pub fn shade(&mut self, cx: f32, cy: f32, hx: f32, hy: f32, c: u32, sd: impl Fn(f32, f32) -> f32) {
        let x0 = ((cx - hx - 1.0).floor() as i32).max(0);
        let x1 = ((cx + hx + 1.0).ceil() as i32).min(self.w);
        let y0 = ((cy - hy - 1.0).floor() as i32).max(0);
        let y1 = ((cy + hy + 1.0).ceil() as i32).min(self.h);
        for y in y0..y1 {
            for x in x0..x1 {
                let a = cov(sd(x as f32 + 0.5 - cx, y as f32 + 0.5 - cy));
                self.blend((y * self.w + x) as usize, c, a);
            }
        }
    }

    pub fn rrect(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, r: f32, c: u32) {
        let (hx, hy) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
        if hx <= 0.0 || hy <= 0.0 {
            return;
        }
        let r = r.min(hx).min(hy);
        let (cx, cy) = (x0 + hx, y0 + hy);
        if r <= 0.0 {
            self.shade(cx, cy, hx, hy, c, |x, y| sd_rbox(x, y, hx, hy, 0.0));
            return;
        }
        // Everything except the four corner squares is fully covered, so it
        // can be written directly instead of evaluated per pixel.
        let (ix0, ix1) = ((x0 + r).ceil() as i32, (x1 - r).floor() as i32);
        let (iy0, iy1) = ((y0 + r).ceil() as i32, (y1 - r).floor() as i32);
        let (ax0, ax1) = ((x0.floor() as i32).max(0), (x1.ceil() as i32).min(self.w));
        let (mx0, mx1) = (ix0.max(0), ix1.min(self.w));
        // Middle rows run the full width; the bands above and below the
        // corner radii only cover the stretch between the corners.
        for y in iy0.max(0)..iy1.min(self.h) {
            let row = (y * self.w) as usize;
            for x in ax0..ax1 {
                self.px[row + x as usize] = c;
            }
        }
        for (ya, yb, xa, xb) in [
            (y0.ceil() as i32, iy0, mx0, mx1),
            (iy1, y1.floor() as i32, mx0, mx1),
        ] {
            for y in ya.max(0)..yb.min(self.h) {
                let row = (y * self.w) as usize;
                for x in xa..xb {
                    self.px[row + x as usize] = c;
                }
            }
        }
        // Only the corners need the anti-aliased distance field.
        let hr = r / 2.0;
        for (qx, qy) in [(x0, y0), (x1 - r, y0), (x0, y1 - r), (x1 - r, y1 - r)] {
            self.shade(qx + hr, qy + hr, hr, hr, c, |dx, dy| {
                sd_rbox(qx + hr + dx - cx, qy + hr + dy - cy, hx, hy, r)
            });
        }
    }

    pub fn circle(&mut self, cx: f32, cy: f32, r: f32, c: u32) {
        self.shade(cx, cy, r, r, c, |x, y| x.hypot(y) - r);
    }

    /// Thick line segment from (x0,y0) to (x1,y1) with stroke half-width `t`.
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, t: f32, c: u32) {
        let (hx, hy) = ((x1 - x0).abs() / 2.0 + t + 1.0, (y1 - y0).abs() / 2.0 + t + 1.0);
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        self.shade(cx, cy, hx, hy, c, |x, y| sd_segment(x, y, x0 - cx, y0 - cy, x1 - cx, y1 - cy, t));
    }

    /// Pulse/heartbeat glyph of overall `size`, centred on `cx`,`cy`.
    pub fn pulse(&mut self, cx: f32, cy: f32, size: f32, c: u32) {
        let h = size / 2.0;
        self.shade(cx, cy, h, h, c, |x, y| pulse_sd(x, y, size));
    }
}

fn sd_rbox(x: f32, y: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let qx = x.abs() - hx + r;
    let qy = y.abs() - hy + r;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// Anti-aliased coverage (0..1) of a rounded rect, for callers that build
/// their own alpha channel instead of painting a colour.
pub fn rrect_cover(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let (hx, hy) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
    if hx <= 0.0 || hy <= 0.0 {
        return 0.0;
    }
    let r = r.min(hx).min(hy);
    cov(sd_rbox(x - (x0 + hx), y - (y0 + hy), hx, hy, r))
}

fn sd_segment(x: f32, y: f32, ax: f32, ay: f32, bx: f32, by: f32, r: f32) -> f32 {
    let (px, py, dx, dy) = (x - ax, y - ay, bx - ax, by - ay);
    let t = ((px * dx + py * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (px - dx * t).hypot(py - dy * t) - r
}

/// Heartbeat / activity pulse glyph of overall `size`, centred on the origin:
/// a flat line with a single spike.
fn pulse_sd(x: f32, y: f32, size: f32) -> f32 {
    let s = size / 2.0;
    let t = s * 0.14;
    // Normalised waypoints of the pulse, scaled to the glyph box.
    let p = [
        (-0.52, 0.02), (-0.24, 0.02), (-0.10, -0.30), (0.08, 0.28), (0.22, 0.02), (0.52, 0.02),
    ];
    let mut d = f32::MAX;
    for k in 0..p.len() - 1 {
        d = d.min(sd_segment(
            x, y,
            p[k].0 * s, p[k].1 * s,
            p[k + 1].0 * s, p[k + 1].1 * s,
            t,
        ));
    }
    d
}

/// Straight-alpha ARGB pixels for a `size`x`size` pulse icon in colour `rgb`.
pub fn pulse_icon(size: i32, rgb: u32) -> Vec<u32> {
    let c = size as f32 / 2.0;
    (0..size * size)
        .map(|i| {
            let (x, y) = ((i % size) as f32 + 0.5 - c, (i / size) as f32 + 0.5 - c);
            let a = cov(pulse_sd(x, y, size as f32));
            (((a * 255.0 + 0.5) as u32) << 24) | rgb
        })
        .collect()
}
