//! `edit.removeBubbleText`: the Bubble Text Remover tool's click. The text in the speech bubble
//! under a point is removed, without AI: the bubble's interior is found as the Bubble Type tool
//! finds it (`photocraft_typer::bubble_find`: outline gaps closed, a click on a letter still finds
//! it), its background modelled, and only the pixels that differ from it (the lettering, with its
//! anti-aliased edge) are painted over with the model.
//!
//! - **Background.** A solid colour (the median of a ring just inside the outline), or a smooth
//!   gradient: a plane (a linear gradient) or a quadratic surface (near enough a radial one),
//!   fitted by least squares over the interior with the lettering rejected as outliers. The
//!   simplest that fits about as well as the best is used.
//! - **Refusal.** A background these don't describe (screentone, a drawing, a texture) leaves the
//!   ring's residual large: the command refuses with an error starting `notPlain` and changes
//!   nothing; Remove with AI is the tool for those.
//! - **Text.** Pixels deviating from the model beyond an adaptive threshold (from the ring's noise;
//!   or `tolerance`), grown through their weaker anti-aliased neighbours and dilated a pixel, or as
//!   far as the light band around them reaches ([`halo`]). A band along the outline ([`MARGIN`]) is
//!   never touched.
//! - **Fill.** The model plus noise matched to the ring's, pasted with a 1 px feather, in one undo
//!   step on the layer (or a new layer above it).

use photocraft_color::PixelFormat;
use photocraft_doc::{Layer, LayerContent};
use photocraft_geom::Rect;
use photocraft_raster::{from_rgba_into, to_rgba};
use photocraft_typer::bubble::Mask;
use photocraft_typer::bubble_find;
use serde_json::{Value, json};

use crate::commands::CommandSpec;
use crate::{EngineError, Result, Session};

/// The command id.
pub const ID: &str = "edit.removeBubbleText";
/// The undo step.
pub const LABEL: &str = "Remove Bubble Text";
/// The refusal for a background that isn't plain (the UI shows it translated).
pub const NOT_PLAIN: &str = "This bubble has no plain background; use Remove with AI";

/// The band (px) along the interior's edge that is never painted: the outline stays as it was.
pub const MARGIN: f32 = 2.0;
/// The ring (px from the edge, past [`MARGIN`]) whose pixels give the solid colour and the noise.
const RING: f32 = 8.0;
/// At most this many interior pixels feed the fit (a grid over larger bubbles).
const MAX_SAMPLES: usize = 24_000;
/// A ring residual (robust sigma, 0..1) above this is a textured background: refused.
const MAX_NOISE: f32 = 0.03;
/// At least this share of the ring must fit the model.
const MIN_RING_FIT: f32 = 0.6;
/// The ring is judged in this many angular sectors…
const SECTORS: usize = 16;
/// …and is a texture when this many of them have pixels off the model.
const TEXTURED_SECTORS: usize = 11;
/// Lettering covering more of the interior than this isn't lettering on a plain bubble.
const MAX_TEXT_SHARE: f32 = 0.7;
/// The farthest (px) from the lettering its light band is looked for.
const MAX_HALO: usize = 14;

fn bad(msg: impl Into<String>) -> EngineError {
    EngineError::BadParams { cmd: ID.into(), msg: msg.into() }
}

/// The background model: per channel (premultiplied RGBA) over the basis `1, u, v, u², v², uv`
/// (bubble-centred coordinates), `terms` of them used.
#[derive(Clone, Copy, Debug)]
struct Model {
    coef: [[f32; 6]; 4],
    terms: usize,
    cx: f32,
    cy: f32,
    scale: f32,
}

impl Model {
    fn basis(&self, x: f32, y: f32) -> [f32; 6] {
        let (u, v) = ((x - self.cx) / self.scale, (y - self.cy) / self.scale);
        [1.0, u, v, u * u, v * v, u * v]
    }

    fn at(&self, x: f32, y: f32) -> [f32; 4] {
        let b = self.basis(x, y);
        let mut out = [0.0; 4];
        for (c, o) in out.iter_mut().enumerate() {
            *o = (0..self.terms).map(|k| self.coef[c][k] * b[k]).sum();
        }
        out
    }
}

/// One fit sample: its position, premultiplied RGBA and whether it lies in the ring.
#[derive(Clone, Copy)]
struct Sample {
    x: f32,
    y: f32,
    px: [f32; 4],
    ring: bool,
}

fn dev(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    (0..4).map(|c| (a[c] - b[c]).abs()).fold(0.0, f32::max)
}

fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let k = v.len() / 2;
    *v.select_nth_unstable_by(k, f32::total_cmp).1
}

/// A robust sigma (1.4826 × the median absolute value) of `res`.
fn robust_sigma(res: &[f32]) -> f32 {
    let mut r = res.to_vec();
    1.4826 * median(&mut r)
}

#[allow(clippy::needless_range_loop)] // Gaussian elimination reads two rows of `m` at once.
/// Least squares of `terms` basis functions over the `use_` samples, by normal equations (in f64).
fn solve(model: &Model, samples: &[Sample], use_: &[bool], terms: usize) -> Option<[[f32; 6]; 4]> {
    let mut a = [[0f64; 6]; 6];
    let mut rhs = [[0f64; 6]; 4];
    let mut n = 0usize;
    for (s, _) in samples.iter().zip(use_).filter(|(_, u)| **u) {
        n += 1;
        let b = model.basis(s.x, s.y).map(f64::from);
        for i in 0..terms {
            for j in 0..terms {
                a[i][j] += b[i] * b[j];
            }
            for (r, v) in rhs.iter_mut().zip(s.px) {
                r[i] += b[i] * f64::from(v);
            }
        }
    }
    if n < terms * 4 {
        return None;
    }
    // Gaussian elimination with partial pivoting, all four right-hand sides at once.
    let mut m = a;
    for col in 0..terms {
        let piv = (col..terms).max_by(|&i, &j| m[i][col].abs().total_cmp(&m[j][col].abs()))?;
        if m[piv][col].abs() < 1e-9 * n as f64 {
            return None;
        }
        m.swap(col, piv);
        for r in rhs.iter_mut() {
            r.swap(col, piv);
        }
        for row in col + 1..terms {
            let f = m[row][col] / m[col][col];
            for k in col..terms {
                m[row][k] -= f * m[col][k];
            }
            for r in rhs.iter_mut() {
                r[row] -= f * r[col];
            }
        }
    }
    let mut coef = [[0f32; 6]; 4];
    for c in 0..4 {
        let mut x = [0f64; 6];
        for i in (0..terms).rev() {
            let s: f64 = (i + 1..terms).map(|k| m[i][k] * x[k]).sum();
            x[i] = (rhs[c][i] - s) / m[i][i];
        }
        for i in 0..terms {
            coef[c][i] = x[i] as f32;
        }
    }
    Some(coef)
}

/// A fitted model and how well it fits: the inliers' residual sigma and the share of the ring
/// that fits.
struct Fit {
    model: Model,
    sigma: f32,
    ring_fit: f32,
    /// Per channel: the residual standard deviation of the ring's inliers (the noise to match).
    noise: [f32; 4],
}

fn inlier_limit(sigma: f32) -> f32 {
    (3.0 * sigma).max(0.03)
}

/// Fit `terms` basis functions robustly: start from `start`'s inliers, refit on the samples within
/// [`inlier_limit`] of the last fit, a few times.
fn fit(base: &Model, samples: &[Sample], start: &[bool], terms: usize) -> Option<Fit> {
    let mut use_ = start.to_vec();
    let mut model = *base;
    model.terms = terms;
    for _ in 0..4 {
        model.coef = solve(&model, samples, &use_, terms)?;
        let res: Vec<f32> = samples.iter().map(|s| dev(&s.px, &model.at(s.x, s.y))).collect();
        let inl: Vec<f32> = res.iter().zip(&use_).filter(|(_, u)| **u).map(|(r, _)| *r).collect();
        let lim = inlier_limit(robust_sigma(&inl));
        use_ = res.iter().map(|r| *r <= lim).collect();
    }
    let res: Vec<f32> = samples.iter().map(|s| dev(&s.px, &model.at(s.x, s.y))).collect();
    let ring: Vec<f32> = samples.iter().zip(&res).filter(|(s, _)| s.ring).map(|(_, r)| *r).collect();
    let sigma_all = robust_sigma(&res.iter().zip(&use_).filter(|(_, u)| **u).map(|(r, _)| *r).collect::<Vec<_>>());
    let lim = inlier_limit(sigma_all);
    let ring_fit = if ring.is_empty() { 0.0 } else { ring.iter().filter(|r| **r <= lim).count() as f32 / ring.len() as f32 };
    let sigma = robust_sigma(&ring);
    let mut noise = [0f32; 4];
    let mut n = 0f32;
    for (s, r) in samples.iter().zip(&res) {
        if s.ring && *r <= lim {
            let m = model.at(s.x, s.y);
            for c in 0..4 {
                noise[c] += (s.px[c] - m[c]).powi(2);
            }
            n += 1.0;
        }
    }
    let noise = noise.map(|v| if n > 0.0 { (v / n).sqrt() } else { 0.0 });
    Some(Fit { model, sigma, ring_fit, noise })
}

/// How far (px) the faint band around the lettering reaches: a scan's sharpening leaves a light
/// edge around the ink, a few levels off the paper. On white it doesn't show; a light grey bubble
/// kept the outline of the letters it lost, too close to the grey to be told apart pixel by pixel.
/// Whole rings of pixels at the same distance from the lettering tell: noise evens out over one, a
/// band doesn't.
///
/// `away`: each pixel's distance from the lettering; `ring_of(k)`: its signed and absolute deviation
/// from the background, `None` where it doesn't count (the outline's own band).
fn halo(away: &[f32], noise: f32, ring_of: &dyn Fn(usize) -> Option<(f32, f32)>) -> f32 {
    let far = 3.0_f32.mul_add(noise, 1.0 / 255.0);
    // Per ring: pixels, the sum of their deviations, how many are off the background.
    let mut rings = [(0u32, 0f32, 0u32); MAX_HALO + 2];
    for (k, d) in away.iter().enumerate().filter(|(_, d)| **d > 0.0) {
        let Some((signed, off)) = ring_of(k) else { continue };
        let r = &mut rings[(d.ceil() as usize - 1).min(MAX_HALO + 1)];
        r.0 += 1;
        r.1 += signed;
        r.2 += u32::from(off > far);
    }
    let of = |(n, sum, off): (u32, f32, u32)| (sum / n.max(1) as f32, off as f32 / n.max(1) as f32);
    // What the background itself does away from the lettering (a gradient the model fits less well).
    let (mean, share) = of(rings[MAX_HALO + 1]);
    let band = |r: &&(u32, f32, u32)| r.0 >= 24 && ((of(**r).0 - mean).abs() > 0.5 / 255.0 || of(**r).1 > share + 0.05);
    rings[..=MAX_HALO].iter().take_while(band).count() as f32
}

/// What the command reads: the pixels it models and where they come from.
struct Source {
    /// Premultiplied RGBA over the interior's box, row-major.
    px: Vec<[f32; 4]>,
}

/// A small deterministic noise in about -1..1 (a sum of three uniform hashes: near Gaussian, sigma
/// about 1), the same for the same pixel and channel.
fn noise(x: i32, y: i32, c: usize) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA77) ^ (c as u32).wrapping_mul(0xC2B2_AE3D);
    let mut sum = 0.0;
    for _ in 0..3 {
        h ^= h >> 15;
        h = h.wrapping_mul(0x2C1B_3C6D);
        h ^= h >> 12;
        h = h.wrapping_mul(0x297A_2D39);
        h ^= h >> 15;
        sum += (h as f32 / u32::MAX as f32) * 2.0 - 1.0;
    }
    sum
}

/// Parse a boolean parameter (absent or null: `default`).
fn flag(p: &Value, key: &str, default: bool) -> Result<bool> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(bad(format!("\"{key}\" must be true or false"))),
    }
}

/// The plan: what to paint, checked before the document changes.
struct Plan {
    region: Rect,
    /// Per pixel of `region`: the paint's weight (0 untouched, 0.5 the feather, 1 the text).
    weight: Vec<f32>,
    /// Per pixel of `region`: the fill (straight RGBA).
    fill: Vec<[f32; 4]>,
    pixels: usize,
    gradient: bool,
}

fn plan(interior: &Mask, src: &Source, tolerance: Option<f32>) -> Result<Plan> {
    let (w, h) = (interior.width, interior.height);
    let (x0, y0) = (interior.x0, interior.y0);
    // Distance (px) from each interior pixel to the nearest pixel outside it.
    let outside: Vec<bool> = interior.px.iter().map(|b| !b).collect();
    let dist = photocraft_algo::selection::edt(&outside, w, h);
    if dist.len() != w * h {
        return Err(EngineError::Other("the bubble is too large".into()));
    }
    let area = interior.px.iter().filter(|b| **b).count();
    let step = (((area as f64) / MAX_SAMPLES as f64).sqrt().ceil() as usize).max(1);
    let mut samples = Vec::new();
    for y in (0..h).step_by(step) {
        for x in (0..w).step_by(step) {
            let k = y * w + x;
            if interior.px[k] && dist[k] > MARGIN {
                samples.push(Sample { x: (x0 + x as i32) as f32, y: (y0 + y as i32) as f32, px: src.px[k], ring: dist[k] <= MARGIN + RING });
            }
        }
    }
    // The ring alone, and denser: a small bubble's ring has few grid samples.
    for y in 0..h {
        for x in 0..w {
            let k = y * w + x;
            if interior.px[k] && dist[k] > MARGIN && dist[k] <= MARGIN + RING && (x % step != 0 || y % step != 0) && (x + y) % 2 == 0 {
                samples.push(Sample { x: (x0 + x as i32) as f32, y: (y0 + y as i32) as f32, px: src.px[k], ring: true });
            }
        }
    }
    if samples.iter().filter(|s| s.ring).count() < 24 {
        return Err(bad("noBubble (tooSmall): the bubble is too small"));
    }
    let base = Model { coef: [[0.0; 6]; 4], terms: 1, cx: x0 as f32 + w as f32 / 2.0, cy: y0 as f32 + h as f32 / 2.0, scale: (w.max(h) as f32 / 2.0).max(1.0) };
    // The ring's median colour: the solid model, and where the outliers (lettering) start.
    let ring: Vec<&Sample> = samples.iter().filter(|s| s.ring).collect();
    let mut solid = base;
    for c in 0..4 {
        let mut v: Vec<f32> = ring.iter().map(|s| s.px[c]).collect();
        solid.coef[c][0] = median(&mut v);
    }
    // A plane over the ring first (robust to a gradient across it), then every model over the
    // whole interior, starting from the plane's inliers.
    let ring_only: Vec<bool> = samples.iter().map(|s| s.ring).collect();
    let r0: Vec<f32> = samples.iter().map(|s| dev(&s.px, &solid.at(s.x, s.y))).collect();
    let ring_res: Vec<f32> = r0.iter().zip(&ring_only).filter(|(_, r)| **r).map(|(v, _)| *v).collect();
    let lim0 = inlier_limit(robust_sigma(&ring_res)).max(0.12);
    let start0: Vec<bool> = r0.iter().zip(&ring_only).map(|(v, r)| *r && *v <= lim0).collect();
    let plane_ring = fit(&base, &samples, &start0, 3);
    let start: Vec<bool> = match &plane_ring {
        Some(f) => samples.iter().map(|s| dev(&s.px, &f.model.at(s.x, s.y)) <= inlier_limit(f.sigma).max(0.06)).collect(),
        None => r0.iter().map(|v| *v <= lim0).collect(),
    };
    let fits: Vec<Fit> = [1usize, 3, 6].iter().filter_map(|&t| fit(&base, &samples, &start, t)).collect();
    let best = fits.iter().map(|f| f.sigma).fold(f32::INFINITY, f32::min);
    let chosen = fits.iter().find(|f| f.sigma <= best * 1.25 + 0.004 && f.ring_fit >= MIN_RING_FIT).or_else(|| fits.first());
    let Some(fit) = chosen else { return Err(EngineError::Other(format!("notPlain: {NOT_PLAIN}"))) };
    if fit.sigma.is_nan() || fit.sigma > MAX_NOISE || fit.ring_fit < MIN_RING_FIT {
        return Err(EngineError::Other(format!("notPlain: {NOT_PLAIN}")));
    }
    // The lettering: far from the model (core), and its weaker anti-aliased edge next to it.
    let sigma = fit.sigma;
    let (hi, lo) = match tolerance {
        Some(t) => (t, t * 0.35),
        None => ((6.0 * sigma).max(0.10), (3.0 * sigma).max(0.035)),
    };
    let model = fit.model;
    // A texture (screentone, grain) differs from the model all around the ring; lettering only
    // reaches it here and there.
    let mut sectors = [(0u32, 0u32); SECTORS];
    for s in samples.iter().filter(|s| s.ring) {
        let a = (s.y - model.cy).atan2(s.x - model.cx);
        let k = (((a / std::f32::consts::TAU + 0.5) * SECTORS as f32) as usize).min(SECTORS - 1);
        sectors[k].0 += 1;
        if dev(&s.px, &model.at(s.x, s.y)) > lo {
            sectors[k].1 += 1;
        }
    }
    let rough = sectors.iter().filter(|(n, o)| *n > 0 && *o as f32 > 0.06 * *n as f32).count();
    if rough >= TEXTURED_SECTORS {
        return Err(EngineError::Other(format!("notPlain: {NOT_PLAIN}")));
    }
    let mut d = vec![0f32; w * h];
    let mut core = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let k = y * w + x;
            if interior.px[k] && dist[k] > MARGIN {
                d[k] = dev(&src.px[k], &model.at((x0 + x as i32) as f32, (y0 + y as i32) as f32));
                core[k] = d[k] > hi;
            }
        }
    }
    let paintable = |k: usize| interior.px[k] && dist[k] > MARGIN;
    let grow = |m: &[bool], cond: &dyn Fn(usize) -> bool| -> Vec<bool> {
        let mut out = m.to_vec();
        for y in 0..h {
            for x in 0..w {
                let k = y * w + x;
                if m[k] || !cond(k) {
                    continue;
                }
                let near = (y.saturating_sub(1)..(y + 2).min(h)).any(|yy| (x.saturating_sub(1)..(x + 2).min(w)).any(|xx| m[yy * w + xx]));
                out[k] = near;
            }
        }
        out
    };
    // What is off the background and touches the lettering, at most `steps` pixels from it.
    let flood = |mask: &mut [bool], steps: usize| {
        let mut front: Vec<usize> = (0..w * h).filter(|&k| mask[k]).collect();
        for _ in 0..steps {
            let mut next = Vec::new();
            for &k in &front {
                let (x, y) = (k % w, k / w);
                for yy in y.saturating_sub(1)..(y + 2).min(h) {
                    for xx in x.saturating_sub(1)..(x + 2).min(w) {
                        let n = yy * w + xx;
                        if !mask[n] && paintable(n) && d[n] > lo {
                            mask[n] = true;
                            next.push(n);
                        }
                    }
                }
            }
            front = next;
        }
    };
    let mut mask = core;
    flood(&mut mask, 3);
    // An outline of the letters' own goes whole, unless the background strays from the model by
    // itself (then it would spread over it).
    let away = photocraft_algo::selection::edt(&mask, w, h);
    let (mut far, mut astray) = (0usize, 0usize);
    for k in (0..w * h).filter(|&k| paintable(k) && away[k] > MAX_HALO as f32) {
        far += 1;
        astray += usize::from(d[k] > lo);
    }
    if astray * 100 < far {
        flood(&mut mask, MAX_HALO);
    }
    // Dilated a pixel (the last of the anti-aliasing), never into the outline's band.
    mask = grow(&mask, &paintable);
    let count = |m: &[bool]| m.iter().filter(|m| **m).count();
    if count(&mask) == 0 {
        return Err(EngineError::Other("noText: no text found in this bubble".into()));
    }
    if count(&mask) as f32 > MAX_TEXT_SHARE * area as f32 {
        return Err(EngineError::Other(format!("notPlain: {NOT_PLAIN}")));
    }
    let away = photocraft_algo::selection::edt(&mask, w, h);
    let reach = halo(&away, sigma, &|k| {
        // The outline has a band of its own: it ends within the ring the noise is read from.
        (interior.px[k] && dist[k] > MARGIN + RING / 2.0).then(|| {
            let (x, y) = ((x0 + (k % w) as i32) as f32, (y0 + (k / w) as i32) as f32);
            let (px, bg) = (src.px[k], model.at(x, y));
            ((0..3).map(|c| px[c] - bg[c]).sum::<f32>() / 3.0, d[k])
        })
    });
    if reach > 0.0 {
        for (k, m) in mask.iter_mut().enumerate() {
            *m |= away[k] <= reach && paintable(k);
        }
    }
    let pixels = count(&mask);
    let feather = grow(&mask, &paintable);
    let mut weight = vec![0f32; w * h];
    let mut fill = vec![[0f32; 4]; w * h];
    for y in 0..h {
        for x in 0..w {
            let k = y * w + x;
            if !feather[k] {
                continue;
            }
            weight[k] = if mask[k] { 1.0 } else { 0.5 };
            let (dx, dy) = (x0 + x as i32, y0 + y as i32);
            let mut m = model.at(dx as f32, dy as f32);
            for (c, v) in m.iter_mut().enumerate() {
                *v += fit.noise[c] * noise(dx, dy, c);
            }
            let a = m[3].clamp(0.0, 1.0);
            let un = |v: f32| if a > 1e-6 { (v / a).clamp(0.0, 1.0) } else { 0.0 };
            fill[k] = [un(m[0]), un(m[1]), un(m[2]), a];
        }
    }
    Ok(Plan { region: Rect::new(x0, y0, x0 + w as i32, y0 + h as i32), weight, fill, pixels, gradient: fit.model.terms > 1 })
}

/// Premultiplied, clamped RGBA.
fn premul(c: [f32; 4]) -> [f32; 4] {
    let a = if c[3].is_finite() { c[3].clamp(0.0, 1.0) } else { 0.0 };
    let v = |x: f32| if x.is_finite() { x.clamp(0.0, 1.0) * a } else { 0.0 };
    [v(c[0]), v(c[1]), v(c[2]), a]
}

/// What the command reads, captured on the calling thread for [`find_and_plan`].
struct Input {
    doc: std::sync::Arc<photocraft_doc::Document>,
    active: Option<photocraft_doc::LayerId>,
    editable: bool,
    sample_all: bool,
    tolerance: Option<f32>,
    search: Search,
    x: i32,
    y: i32,
}

/// The caller's search sizes (`gapRadius`, `reach`, `window`), each `None` for the automatic one.
#[derive(Clone, Copy, Debug, Default)]
struct Search {
    gap_radius: Option<i32>,
    reach: Option<i32>,
    /// The largest window's half side; `Some(None)`: the whole page.
    window: Option<Option<i32>>,
}

impl Search {
    fn parse(p: &Value) -> Result<Search> {
        let px = |key: &str, max: i32| -> Result<Option<i32>> {
            match p.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(a)) if a == "auto" => Ok(None),
                Some(v) => match v.as_f64() {
                    Some(n) if n.is_finite() && (1.0..=f64::from(max)).contains(&n) => Ok(Some(n.round() as i32)),
                    _ => Err(bad(format!("\"{key}\" must be 1..{max} (px) or \"auto\""))),
                },
            }
        };
        let window = match p.get("window") {
            None | Some(Value::Null) => None,
            Some(Value::String(a)) if a == "auto" => None,
            Some(Value::String(a)) if a == "page" => Some(None),
            Some(v) => match v.as_f64() {
                Some(n) if n.is_finite() && (16.0..=f64::from(MAX_WINDOW)).contains(&n) => Some(Some(n.round() as i32)),
                _ => return Err(bad(format!("\"window\" must be 16..{MAX_WINDOW} (px, half the side of the square searched around the click), \"page\" or \"auto\""))),
            },
        };
        Ok(Search { gap_radius: px("gapRadius", bubble_find::MAX_GAP_RADIUS)?, reach: px("reach", bubble_find::MAX_REACH)?, window })
    }

    /// The search at `(x, y)` on `img` covering `area` (of the page `page`): sized for the ink
    /// there, the caller's sizes over it, bounded to the windows unless the page is asked for.
    fn opts(&self, img: &[[u8; 4]], area: Rect, page: Rect, (x, y): (i32, i32)) -> bubble_find::Opts {
        let mut o = bubble_find::Opts::auto_in(img, area, page, (x, y)).bounded(page);
        if let Some(r) = self.gap_radius {
            o.gap_radius = r;
        }
        if let Some(r) = self.reach {
            o.reach = r;
        }
        match self.window {
            Some(Some(h)) => o = o.with_window(h),
            Some(None) => o.page = true,
            None => {}
        }
        o
    }
}

/// The largest `window` a caller may ask for (px).
const MAX_WINDOW: i32 = 1 << 16;

/// The search's sizes, as reported.
fn search_json(o: &bubble_find::Opts) -> Value {
    json!({
        "scale": (o.scale * 100.0).round() / 100.0,
        "gapRadius": o.gap_radius,
        "reach": o.reach,
        "window": if o.page { json!("page") } else { json!(o.windows[1]) },
    })
}

/// What to paint in `interior`: from the active layer's pixels, or the page's (`page`, which may
/// be a window of it holding the interior).
fn plan_in(page: &crate::typer_place_cmds::support::PageImage, inp: &Input, interior: &Mask) -> Result<Plan> {
    let region = Rect::new(interior.x0, interior.y0, interior.x0 + interior.width as i32, interior.y0 + interior.height as i32);
    let (w, h) = (interior.width, interior.height);
    let surf = inp.active.and_then(|id| inp.doc.layer(id)).and_then(|l| l.surface()).filter(|_| inp.editable && !inp.sample_all);
    let src = match surf {
        Some(surf) => {
            let fmt = surf.format();
            let n = fmt.channels().max(1);
            let raw = surf.read_region(region);
            if raw.len() != w * h * n {
                return Err(EngineError::Other("could not read the layer's pixels".into()));
            }
            Source { px: raw.chunks_exact(n).map(|c| premul(to_rgba(&fmt, c))).collect() }
        }
        None => {
            // The page image (without type layers), the box clipped to it.
            let pa = page.area;
            let pw = pa.width() as usize;
            let mut px = vec![[0f32; 4]; w * h];
            for yy in 0..h {
                for xx in 0..w {
                    let (dx, dy) = (region.x0 + xx as i32, region.y0 + yy as i32);
                    if pa.contains(dx, dy)
                        && let Some(q) = page.img.get((dy - pa.y0) as usize * pw + (dx - pa.x0) as usize)
                    {
                        px[yy * w + xx] = premul(q.map(|v| f32::from(v) / 255.0));
                    }
                }
            }
            Source { px }
        }
    };
    plan(interior, &src, inp.tolerance)
}

/// The bubble at the click and what to paint in it: the heavy part, run as a background job
/// (it froze phones for seconds on the page's main thread).
fn find_and_plan(page: &crate::typer_place_cmds::support::PageImage, inp: &Input) -> Result<(Plan, &'static str, bubble_find::Opts)> {
    let (x, y) = (inp.x, inp.y);
    let plan_in = |interior: &Mask| plan_in(page, inp, interior);
    let o = inp.search.opts(&page.img, page.area, page.area, (x, y));
    // The bubble: closed, else cut by the image's edge, else (it opens onto a panel border or the
    // gutter) the block of lettering under the click with a margin, its panel lines kept as walls.
    match bubble_find::find_opts(&page.img, page.area, (x, y), false, &o) {
        Ok(found) => Ok((plan_in(&found.interior)?, "bubble", o)),
        Err(miss) => {
            let mut first: Option<EngineError> = None;
            // A region past the window without touching the page edge is no bubble cut by it
            // (the walled flood would only cross the window again).
            if miss != bubble_find::Miss::Beyond
                && let Ok(found) = bubble_find::find_opts(&page.img, page.area, (x, y), true, &o)
            {
                match plan_in(&found.interior) {
                    Ok(p) => return Ok((p, "edge", o)),
                    Err(e) => first = Some(e),
                }
            }
            if let Some(c) = photocraft_typer::text_cluster::find_scaled(&page.img, page.area, (x, y), o.scale) {
                let m = crate::type_bubble_cmds::open_bubble(page, x, y).map(|f| f.interior).unwrap_or_else(|| {
                    let mut m = c.walls.clone();
                    m.px.iter_mut().for_each(|v| *v = !*v);
                    m
                });
                match plan_in(&m) {
                    Ok(p) => return Ok((p, "textCluster", o)),
                    Err(e) => first = first.or(Some(e)),
                }
            }
            Err(first.unwrap_or_else(|| crate::type_bubble_cmds::no_bubble(miss)))
        }
    }
}

/// Half the sides of the windows around the click composited first when the cached page is stale
/// (a phone spent seconds compositing a 16 MP page for one bubble), smallest first.
const CLICK_WINDOWS: [i32; 2] = [448, 1088];

/// The click on a stale page, its bubble found and planned in a window of the page composited
/// around the click (the same as on the page, see [`bubble_find::find_in_window`]): `None`
/// (composite the page) when the page is current, a window would be most of what is stale
/// anyway, or the bubble needs the page (larger than the windows, open, or a miss).
fn in_window(page: &crate::typer_place_cmds::support::PageWork, inp: &Input) -> Option<Result<(Plan, &'static str, bubble_find::Opts)>> {
    let (area, stale) = page.stale_area()?;
    let size = |r: &Rect| u64::from(r.width()) * u64::from(r.height());
    for half in CLICK_WINDOWS {
        let win = Rect::new(inp.x - half, inp.y - half, inp.x + half + 1, inp.y + half + 1).intersect(&area);
        if size(&win) * 2 > size(&stale) {
            return None;
        }
        let wp = page.window(win)?;
        let o = inp.search.opts(&wp.img, win, area, (inp.x, inp.y));
        match bubble_find::find_in_window_opts(&wp.img, win, area, (inp.x, inp.y), &o) {
            // A bounded search finds it too only when it stays inside the search's window.
            Some(Ok(found)) if o.page || within(&found.interior, &o, area, (inp.x, inp.y)) => {
                return Some(plan_in(&wp, inp, &found.interior).map(|p| (p, "bubble", o)));
            }
            Some(Ok(_)) => return None,
            // Not closed: the fallbacks read the page around it.
            Some(Err(_)) => return None,
            // It reached the window's side: the next window.
            None => {}
        }
    }
    None
}

/// Whether `interior` stays clear of the sides (those inside the page `area`) of `o`'s largest
/// window around `seed`, by the margin a bounded flood keeps from them.
fn within(interior: &Mask, o: &bubble_find::Opts, area: Rect, seed: (i32, i32)) -> bool {
    let half = o.windows[1];
    let win = Rect::new(seed.0.saturating_sub(half), seed.1.saturating_sub(half), seed.0.saturating_add(half + 1), seed.1.saturating_add(half + 1)).intersect(&area);
    let Some(b) = interior.bounds() else { return false };
    let m = o.gap_radius + 7;
    (win.x0 <= area.x0 || b.x0 - m > win.x0)
        && (win.y0 <= area.y0 || b.y0 - m > win.y0)
        && (win.x1 >= area.x1 || b.x1 + m < win.x1 - 1)
        && (win.y1 >= area.y1 || b.y1 + m < win.y1 - 1)
}

/// The speech bubble around `(x, y)` as this tool finds it, closed (not one cut by the page's
/// edge or open onto a panel, which this tool takes too when clicked: what those hold is often
/// text over art), with its body's bounds (without the tail) and whether its background is plain
/// enough for this tool to clean it. For Text Selection, which gives the pieces in such a bubble
/// to this tool.
pub(crate) fn bubble_at(page: &crate::typer_place_cmds::support::PageImage, doc: &std::sync::Arc<photocraft_doc::Document>, x: i32, y: i32) -> Option<BubbleAt> {
    let o = Search::default().opts(&page.img, page.area, page.area, (x, y));
    let found = bubble_find::find_opts(&page.img, page.area, (x, y), false, &o).ok()?;
    let b = found.body.bounds()?;
    let shape = bubble_find::rectangularity(&found.interior).map_or(0.0, |r| r.0);
    let inp = Input { doc: doc.clone(), active: None, editable: false, sample_all: true, tolerance: None, search: Search::default(), x, y };
    let plain = plan_in(page, &inp, &found.interior).is_ok();
    Some(BubbleAt { interior: found.interior, body: Rect::new(b.x0, b.y0, b.x1, b.y1), shape, plain })
}

/// What [`bubble_at`] finds.
pub(crate) struct BubbleAt {
    pub interior: Mask,
    /// The bounds of its body (without the tail).
    pub body: Rect,
    /// How much of its smallest enclosing rectangle it fills, tail included: an ellipse 0.79, a
    /// box 1, white paper between lines and drawings less.
    pub shape: f64,
    pub plain: bool,
}

fn remove_bubble_text(s: &mut Session, p: &Value) -> Result<Value> {
    if !p.is_object() && !p.is_null() {
        return Err(bad("params must be a JSON object"));
    }
    let coord =
        |k: &str| p.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && v.abs() < 1e9).ok_or_else(|| bad("\"x\" and \"y\" must be document pixels"));
    let (x, y) = (coord("x")?.floor() as i32, coord("y")?.floor() as i32);
    let tolerance = match p.get("tolerance") {
        None | Some(Value::Null) => None,
        Some(Value::String(a)) if a == "auto" => None,
        Some(v) => match v.as_f64() {
            Some(t) if (1.0..=255.0).contains(&t) => Some((t / 255.0) as f32),
            _ => return Err(bad("\"tolerance\" must be 1..255 (a colour difference) or \"auto\"")),
        },
    };
    let mut sample_all = flag(p, "sampleAll", false)?;
    let mut new_layer = flag(p, "newLayer", false)?;
    // The layer painted: the active pixel layer; a type, shape or other layer (or none) gets the
    // result on a new layer, modelled from what is seen.
    let (doc, active, editable) = {
        let d = s.active().ok_or(EngineError::NoDocument)?;
        let active = d.active_layer;
        let editable = active.and_then(|id| d.doc.layer(id)).is_some_and(|l| matches!(l.content, LayerContent::Raster(_)));
        if editable && let Some(id) = active {
            let locks = d.doc.effective_locks(id);
            if !new_layer && (locks.all || locks.pixels) {
                return Err(EngineError::Other(format!("the layer \"{}\" is locked", d.doc.layer(id).map(|l| l.name.as_str()).unwrap_or(""))));
            }
        }
        (d.doc.clone(), active, editable)
    };
    if !editable {
        sample_all = true;
        new_layer = true;
    }
    // A pixel layer with nothing at the click (a layer of cleans, a new empty layer): the page is
    // read from what is seen and the result painted on that layer, so a click after a clean that
    // made such a layer finds the bubble instead of an empty layer ("noBubble").
    if editable
        && !sample_all
        && let Some(surf) = active.and_then(|id| doc.layer(id)).and_then(|l| l.surface())
        && surf.format().alpha
        && surf.pixel(x, y).last().is_some_and(|a| *a <= 0.0)
    {
        sample_all = true;
    }
    let layer_fmt = active.and_then(|id| doc.layer(id)).and_then(|l| l.surface()).map(|s| s.format());
    // The page is composited (where it changed) in the job too.
    let page = crate::typer_place_cmds::page_work(s)?;
    let search = Search::parse(p)?;
    let inp = Input { doc, active, editable, sample_all, tolerance, search, x, y };
    crate::jobs::run(
        s,
        LABEL,
        true,
        move |_ctx| {
            if let Some(r) = in_window(&page, &inp) {
                return Ok((None, r));
            }
            let page = page.finish();
            let r = find_and_plan(&page, &inp);
            Ok((Some(page), r))
        },
        move |s, (page, r)| {
            if let Some(page) = page {
                crate::typer_place_cmds::install_page(s, page);
            }
            let (plan, region_kind, opts) = r?;
            let mut out = apply(s, plan, region_kind, active, layer_fmt, new_layer)?;
            out["search"] = search_json(&opts);
            Ok(out)
        },
    )
}

/// Paints the plan (one undo step) and reports it.
fn apply(
    s: &mut Session,
    plan: Plan,
    region_kind: &str,
    active: Option<photocraft_doc::LayerId>,
    layer_fmt: Option<PixelFormat>,
    new_layer: bool,
) -> Result<Value> {
    let Plan { region, weight, fill, pixels, gradient } = plan;
    let layer = s.edit(LABEL, |doc, act| {
        if new_layer {
            let base = layer_fmt.unwrap_or_else(|| PixelFormat { alpha: true, ..doc.pixel_format() });
            let mut l = Layer::raster(doc.next_layer_name("Bubble Clean"), PixelFormat { alpha: true, ..base });
            let lf = l.surface().map(|s| s.format()).unwrap_or(PixelFormat { alpha: true, ..base });
            let ln = lf.channels();
            let mut px = vec![0.0f32; weight.len() * ln];
            let mut enc = [0.0f32; 8];
            for (k, &wt) in weight.iter().enumerate() {
                if wt > 0.0 {
                    let f = fill[k];
                    from_rgba_into(&lf, [f[0], f[1], f[2], f[3] * wt], &mut enc);
                    px[k * ln..(k + 1) * ln].copy_from_slice(&enc[..ln]);
                }
            }
            if let Some(surf) = l.surface_mut() {
                surf.write_region(region, &px);
                surf.prune();
            }
            // The new layer goes above and the layer being worked on stays active: the next click
            // reads the page again, not the new layer (which has only this bubble's fill).
            let _ = act;
            return Ok(doc.insert_above(active, l));
        }
        let id = active.ok_or(EngineError::Other("no active layer".into()))?;
        let surf = crate::edit_menu_cmds::writable_surface(doc, id)?;
        let fmt = surf.format();
        let n = fmt.channels();
        let mut out = surf.read_region(region);
        let mut enc = [0.0f32; 8];
        for (k, &wt) in weight.iter().enumerate() {
            if wt > 0.0 {
                let o = premul(to_rgba(&fmt, &out[k * n..(k + 1) * n]));
                let f = fill[k];
                let fp = [f[0] * f[3], f[1] * f[3], f[2] * f[3], f[3]];
                let m: [f32; 4] = std::array::from_fn(|c| o[c] + (fp[c] - o[c]) * wt);
                let a = m[3];
                let un = |v: f32| if a > 1e-6 { (v / a).clamp(0.0, 1.0) } else { 0.0 };
                from_rgba_into(&fmt, [un(m[0]), un(m[1]), un(m[2]), a], &mut enc);
                out[k * n..(k + 1) * n].copy_from_slice(&enc[..n]);
            }
        }
        surf.write_region(region, &out);
        Ok(id)
    })?;
    if let Some(st) = s.active_mut() {
        st.last_damage = Some(region);
    }
    let bounds = s.active().map_or(region, |d| region.intersect(&d.doc.bounds()));
    Ok(json!({
        "ok": true,
        "layer": layer.0,
        "bubbleBounds": [bounds.x0, bounds.y0, bounds.width(), bounds.height()],
        "pixels": pixels,
        "background": if gradient { "gradient" } else { "solid" },
        "region": region_kind,
        "newLayer": new_layer,
    }))
}

fn enabled(s: &Session) -> std::result::Result<(), String> {
    s.active().map(|_| ()).ok_or_else(|| "no document".into())
}

pub fn specs() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: ID,
        label: LABEL,
        menu: &[],
        shortcut: None,
        params: r##"{"x":px,"y":px (the click),"tolerance"?:1..255|"auto" (how far from the background, as a colour difference, a pixel counts as text; default auto: from the bubble's noise),"sampleAll"?:bool (model the background from every visible layer, not the active one; default false),"newLayer"?:bool (the result on a new layer above; default false),"gapRadius"?:1..32|"auto" (px: outline gaps up to about twice this wide stay shut),"reach"?:1..512|"auto" (px: how far from the click a light pixel to start from may be),"window"?:16..65536|"page"|"auto" (px: half the side of the largest square searched around the click, or the whole page)} → {"ok":true,"layer","bubbleBounds":[x,y,w,h],"pixels" (painted),"background":"solid"|"gradient","region","newLayer","search":{"scale","gapRadius","reach","window"}}. The Bubble Text Remover tool's click: the text in the speech bubble, narration box or SFX bubble at the point is removed without AI. The bubble is found as for type.createInBubble (a click on a letter still finds it; a bubble cut by the page edge, or one that opens onto a panel border or the gutter, is bounded by the edge or by its lettering's block, its panel lines kept as walls; "region" says which: "bubble", "edge" or "textCluster"); its background is a solid colour or a smooth gradient fitted around the lettering, and only the pixels that differ from it (with their anti-aliased edge, a 1 px feather) are painted with it plus matching noise; a 2 px band along the outline is never touched. The search is sized for the page's resolution: the ink's stroke width around the click gives its scale against a 1x page (about 1500 px wide), and the gap radius (2 px at 1x), the reach (24 px) and the windows (384 and 1024 px) scale with it ("search" in the result says what was used); it stays in its windows unless "window":"page", so a click with no bubble answers at once. Errors: "noBubble (…)" with no bubble there ("beyondWindow" when the light area reaches past the search window), "notPlain: …" when the background isn't plain (screentone, art: use Remove with AI), "noText: …" when nothing in it differs; none changes anything. A type, shape or other non-pixel active layer gets the result on a new layer; a pixel layer with nothing at the click (a layer of cleans) reads what is seen and is painted. The active layer never changes. One undo step"##,
        enabled,
        journal: true,
        run: remove_bubble_text,
    }]
}

#[cfg(test)]
#[path = "bubble_text_cmds/tests.rs"]
mod tests;
