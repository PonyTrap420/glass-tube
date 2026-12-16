// The Glass Tube logo, drawn in code so the window, the title bar and the
// exe icon (see build.rs, which includes this file) all share one source.
//
// A rounded square in a coral to violet gradient, a glass lens with a rim of
// light, a play triangle, and a tray below it that says "download".

#[derive(Clone, Copy)]
struct Rgba(f32, f32, f32, f32);

fn hex(c: u32, a: f32) -> Rgba {
    Rgba(((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0, a)
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba(a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t, a.3 + (b.3 - a.3) * t)
}

/// Premultiplied "over".
fn over(dst: [f32; 4], c: Rgba) -> [f32; 4] {
    let a = c.3;
    [c.0 * a + dst[0] * (1.0 - a), c.1 * a + dst[1] * (1.0 - a), c.2 * a + dst[2] * (1.0 - a), a + dst[3] * (1.0 - a)]
}

fn squircle(x: f32, y: f32, r: f32) -> bool {
    let n = 5.0;
    (x.abs().powf(n) + y.abs().powf(n)).powf(1.0 / n) <= r
}

/// Signed distance to a triangle (negative inside).
fn sd_triangle(p: (f32, f32), a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    let sub = |u: (f32, f32), v: (f32, f32)| (u.0 - v.0, u.1 - v.1);
    let dot = |u: (f32, f32), v: (f32, f32)| u.0 * v.0 + u.1 * v.1;
    let (e0, e1, e2) = (sub(b, a), sub(c, b), sub(a, c));
    let (v0, v1, v2) = (sub(p, a), sub(p, b), sub(p, c));
    let seg = |v: (f32, f32), e: (f32, f32)| {
        let t = (dot(v, e) / dot(e, e)).clamp(0.0, 1.0);
        let d = (v.0 - e.0 * t, v.1 - e.1 * t);
        dot(d, d)
    };
    let s = (e0.0 * e2.1 - e0.1 * e2.0).signum();
    let cross = |v: (f32, f32), e: (f32, f32)| s * (v.0 * e.1 - v.1 * e.0);
    let d = seg(v0, e0).min(seg(v1, e1)).min(seg(v2, e2));
    let inside = cross(v0, e0).min(cross(v1, e1)).min(cross(v2, e2));
    -d.sqrt() * inside.signum()
}

fn rounded_bar(x: f32, y: f32, cx: f32, cy: f32, w: f32, h: f32) -> bool {
    let r = h / 2.0;
    let dx = ((x - cx).abs() - (w / 2.0 - r)).max(0.0);
    let dy = (y - cy).abs();
    dx * dx + dy * dy <= r * r
}

/// The color of one point of the logo, in unit coordinates.
fn sample(u: f32, v: f32) -> [f32; 4] {
    let (x, y) = (u - 0.5, v - 0.5);
    let mut c = [0.0; 4];
    let r = 0.45;
    if !squircle(x, y, r) {
        return c;
    }
    // Body: coral, rose, violet along the diagonal.
    let t = (u * 0.55 + v * 0.75) / 1.3;
    let body = if t < 0.5 {
        mix(hex(0xFF7A45, 1.0), hex(0xFF1F5A, 1.0), t * 2.0)
    } else {
        mix(hex(0xFF1F5A, 1.0), hex(0x7B2FF7, 1.0), (t - 0.5) * 2.0)
    };
    c = over(c, body);

    // Sheen over the top half, like light on curved glass.
    let ex = x / 0.52;
    let ey = (v - 0.16) / 0.30;
    if ex * ex + ey * ey <= 1.0 {
        c = over(c, Rgba(1.0, 1.0, 1.0, 0.20 * (1.0 - (v / 0.5)).clamp(0.0, 1.0)));
    }
    // Rim of light around the edge, brighter at the top.
    if !squircle(x, y, r - 0.014) {
        c = over(c, Rgba(1.0, 1.0, 1.0, 0.55 - 0.4 * v));
    }

    // The lens.
    let (lx, ly) = (u - 0.5, v - 0.455);
    let d = (lx * lx + ly * ly).sqrt();
    let lr = 0.255;
    if d <= lr {
        c = over(c, Rgba(1.0, 1.0, 1.0, 0.14 + 0.10 * (-ly / lr).max(0.0)));
        if d >= lr - 0.012 {
            c = over(c, Rgba(1.0, 1.0, 1.0, 0.55 - 0.35 * ((ly / lr) + 1.0) / 2.0));
        }
    }

    // Play triangle, with rounded corners.
    let tri = sd_triangle((u, v), (0.445, 0.355), (0.445, 0.555), (0.60, 0.455)) - 0.018;
    if tri <= 0.0 {
        c = over(c, Rgba(1.0, 1.0, 1.0, 1.0));
    }

    // Download tray.
    if rounded_bar(u, v, 0.5, 0.80, 0.34, 0.055) {
        c = over(c, Rgba(1.0, 1.0, 1.0, 0.95));
    }
    c
}

/// Renders the logo at `size` by `size` pixels as straight RGBA.
pub fn render(size: u32) -> Vec<u8> {
    let ss = if size <= 64 { 6 } else { 4 };
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..ss {
                for sx in 0..ss {
                    let u = (px as f32 + (sx as f32 + 0.5) / ss as f32) / size as f32;
                    let v = (py as f32 + (sy as f32 + 0.5) / ss as f32) / size as f32;
                    let c = sample(u, v);
                    for i in 0..4 {
                        acc[i] += c[i];
                    }
                }
            }
            let n = (ss * ss) as f32;
            let a = acc[3] / n;
            let un = |c: f32| {
                if a > 0.0 { ((c / n) / a * 255.0).round().clamp(0.0, 255.0) as u8 } else { 0 }
            };
            out.extend([un(acc[0]), un(acc[1]), un(acc[2]), (a * 255.0).round() as u8]);
        }
    }
    out
}
