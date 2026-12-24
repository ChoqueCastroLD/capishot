use super::display::{GPU_OUTPUT, cache_key, canvas_display, display_doc, display_image, texture_key};
use super::filter_preview::filter_channel_preview;
use super::strokes::live_stroke;
use super::view_xform::ViewXform;
use super::{CanvasCache, CpuTextures, DRect, DetailTexture, Document, InView, LayerContent, PhotocraftApp, TextureOptions, pos2};

/// Largest texture side we upload; bigger documents are uploaded downsampled, with the part in
/// view added at the screen's resolution when zoomed in (`detail_plan`).
pub const MAX_TEXTURE: u32 = 4096;

/// The largest texture side to upload on this device: [`MAX_TEXTURE`], or less where the GPU
/// allows less (2048 on some older or low-end GPUs and WebGL contexts). Past the device's limit
/// egui asserts and the backend fails to create the texture.
pub(super) fn texture_side(ctx: &egui::Context) -> u32 {
    clamp_texture_side(ctx.input(|i| i.max_texture_side))
}

/// [`texture_side`] for a device whose largest texture side is `max_texture_side`.
pub(super) fn clamp_texture_side(max_texture_side: usize) -> u32 {
    u32::try_from(max_texture_side).unwrap_or(MAX_TEXTURE).clamp(1, MAX_TEXTURE)
}

/// How many document pixels per side one texel of the CPU canvas texture of a `size` document
/// holds when textures are at most `side` texels per side: 1 (full resolution) when it fits.
pub(super) fn texture_factor(size: [u32; 2], side: u32) -> u32 {
    size[0].max(size[1]).div_ceil(side.max(1)).max(1)
}

/// What the CPU canvas draws over its reduced texture so a large document shows its own pixels
/// at 100 % (#7568): the part of the document in view (`region`, document pixels) composited at
/// one texel per `factor` pixels, a power of two no coarser than the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DetailPlan {
    pub factor: u32,
    pub region: DRect,
}

/// The detail region snaps outward to multiples of this many texels, so a small pan reuses it.
const DETAIL_QUANTUM: i32 = 256;

/// The detail texture a CPU canvas view of a `size` document needs, at `zoom` physical pixels
/// per document pixel over `visible` (document pixels), with textures at most `side` texels per
/// side: `None` when the whole-document texture is already as fine as the screen (a document
/// that fits, or a view zoomed out far enough), or nothing of the document is in view.
///
/// A document over `side` (4096 px, or the device's smaller limit) is uploaded reduced, so at
/// 100 % it was drawn magnified and blurred. The detail costs what the window shows, not what the
/// document holds: its side is capped by `side` like any texture, coarsening by powers of two.
pub(crate) fn detail_plan(size: [u32; 2], side: u32, zoom: f32, visible: DRect) -> Option<DetailPlan> {
    if !zoom.is_finite() || zoom <= 0.0 {
        return None;
    }
    let base = texture_factor(size, side);
    let mut factor = crate::adjust_preview::proxy_factor(zoom);
    let bounds = DRect::new(0, 0, i32::try_from(size[0]).ok()?, i32::try_from(size[1]).ok()?);
    let v = visible.intersect(&bounds);
    if v.is_empty() {
        return None;
    }
    while factor < base {
        let q = DETAIL_QUANTUM.saturating_mul(i32::try_from(factor).unwrap_or(i32::MAX));
        let up = |x: i32| x.div_euclid(q).saturating_add(i32::from(x.rem_euclid(q) != 0)).saturating_mul(q);
        let region = DRect::new(v.x0.div_euclid(q).saturating_mul(q), v.y0.div_euclid(q).saturating_mul(q), up(v.x1), up(v.y1)).intersect(&bounds);
        // A reduced region's texel count can round one up (`render_reduced_damage`'s cells).
        let fits = |n: u32| n.div_ceil(factor).saturating_add(1) <= side;
        // Snapped when that fits, else just what is in view (a window near the device's limit).
        for region in [region, v] {
            if !region.is_empty() && fits(region.width()) && fits(region.height()) {
                return Some(DetailPlan { factor, region });
            }
        }
        factor = factor.saturating_mul(2);
    }
    None
}

/// What the CPU canvas of document `idx` on `output` draws this frame (see [`cpu_target`]).
pub(crate) struct CpuTarget {
    pub doc: std::sync::Arc<Document>,
    pub revision: u64,
    /// The preview key ([`display_doc`]), without the display's.
    pub preview_key: u64,
    pub display: Option<std::sync::Arc<photocraft_engine::display_color::CanvasDisplay>>,
    pub display_key: u64,
    /// What changed since the tiles were drawn, when only a rectangle did (document pixels).
    pub damage: Option<DRect>,
    pub id: photocraft_doc::DocId,
}

/// The document state the CPU canvas (`cpu_canvas`) shows for document `idx` on `output`, and
/// what changed since its tiles were drawn.
pub(crate) fn cpu_target(app: &mut PhotocraftApp, idx: usize, output: Option<u32>) -> Option<CpuTarget> {
    let (revision, last_damage, id) = {
        let st = app.session.documents().get(idx)?;
        (st.revision, st.last_damage.map(|r| if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) }), st.doc.id)
    };
    let (mut doc, mut preview_key) = display_doc(app, idx);
    // As in `ensure_texture`: a large document's adjustment preview is drawn by the proxy path.
    if crate::adjust_preview::shown_key(app) == Some(preview_key)
        && let Some(st) = app.session.documents().get(idx)
        && crate::proxy::preview_factor(&st.doc, crate::proxy::reduced_previews(app)) > 1
    {
        (doc, preview_key) = (st.doc.clone(), 0);
    }
    let (display, display_key) = canvas_display(app, &doc, output);
    let seen = app.canvases.get(&cache_key(id, output)).and_then(|c| c.tiles.as_ref()).and_then(crate::cpu_canvas::TileCanvas::shown);
    let damage = seen.and_then(|seen| damage_since(app, idx, seen, (revision, preview_key), display_key, last_damage));
    Some(CpuTarget { doc, revision, preview_key, display, display_key, damage, id })
}

/// The CPU canvas texture's sampling (#4810). Zoomed in, a full-resolution texture shows each
/// document pixel as a crisp square, as the GPU canvas's sharp nearest filter and Photoshop do;
/// zoomed out it is still filtered. A reduced texture (`factor` > 1) stays bilinear: its texels
/// are averages of several pixels, and squares of them would be blocks the image doesn't have.
pub(crate) fn canvas_texture_options(factor: u32) -> TextureOptions {
    if factor > 1 { TextureOptions::LINEAR } else { TextureOptions { magnification: egui::TextureFilter::Nearest, ..TextureOptions::LINEAR } }
}

/// Make sure the canvas texture for document `idx` on `display` is current; returns (texture
/// id, scale).
pub fn ensure_texture(app: &mut PhotocraftApp, ctx: &egui::Context, idx: usize, display: Option<u32>) -> Option<(egui::TextureId, f32)> {
    ensure_texture_in_view(app, ctx, idx, display, None).map(|t| (t.texture, t.scale))
}

/// The document area a filter preview of `preview` size covers, for a `doc` sized document
/// previewed at proxy factor `k`: the document's bounds when it is the document's size (reduced by
/// `k`), else its own size (times `k`) centred on the document's centre, as the GPU canvas centres
/// a size-changing preview (Image › Rotation).
pub(super) fn preview_bounds(doc: photocraft_geom::Size, preview: photocraft_geom::Size, k: u32) -> DRect {
    let k = k.max(1);
    let full = DRect::from_size(doc);
    if doc.width.div_ceil(k) == preview.width && doc.height.div_ceil(k) == preview.height {
        return full;
    }
    let side = |p: u32, d: u32| {
        let covered = i64::from(p) * i64::from(k);
        let x0 = (i64::from(d) - covered).div_euclid(2);
        let clamp = |v: i64| v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        (clamp(x0), clamp(x0 + covered))
    };
    let (x0, x1) = side(preview.width, doc.width);
    let (y0, y1) = side(preview.height, doc.height);
    DRect::new(x0, y0, x1, y1)
}

/// [`ensure_texture`], and for a canvas showing `view` of a document too large for one
/// full-resolution texture, the detail texture of the part in view ([`detail_plan`], #7568).
pub(crate) fn ensure_texture_in_view(
    app: &mut PhotocraftApp,
    ctx: &egui::Context,
    idx: usize,
    display: Option<u32>,
    view: Option<InView>,
) -> Option<CpuTextures> {
    let output = display;
    let (revision, last_damage, id) = {
        let st = app.session.documents().get(idx)?;
        (st.revision, st.last_damage.map(|r| if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) }), st.doc.id)
    };
    let (mut doc, mut preview_key) = display_doc(app, idx);
    // A filter dialog's live preview: the GPU canvas draws it from its own texture, but this CPU
    // canvas (no usable GPU, a flipped or pixel-aspect-corrected view, a GPU fallback) showed the
    // document unfiltered. Its result is drawn here instead, as the channel views draw it.
    // A preview reduced for a zoomed-out view (a proxy, factor `k`) covers the whole document at
    // its own size. One whose dimensions change otherwise (Image › Rotation) covers its own area,
    // centred on the document's, as the GPU canvas draws it (`preview_bounds`).
    let committed = app.session.documents().get(idx).map(|st| st.doc.bounds()).unwrap_or(doc.bounds());
    let mut bounds = committed;
    let mut reduced = false;
    if let Some((preview, key)) = filter_channel_preview(app, idx, ctx) {
        let k = app.filter_preview.as_ref().map_or(1, |p| p.key.k.max(1));
        bounds = preview_bounds(committed.size(), preview.size, k);
        (doc, preview_key, reduced) = (preview, key, k > 1);
    }
    // Detail textures and partial redraws work in the document's own pixels.
    let reduced = reduced || bounds != committed;
    let view = view.filter(|_| !reduced);
    // A flipped view draws a GPU machine's canvas through here: an adjustment dialog's preview of
    // a large document (taken by the GPU path) would cost a full-size CPU composite per change.
    if crate::adjust_preview::shown_key(app) == Some(preview_key)
        && let Some(st) = app.session.documents().get(idx)
        && crate::proxy::preview_factor(&st.doc, crate::proxy::reduced_previews(app)) > 1
    {
        (doc, preview_key) = (st.doc.clone(), 0);
    }
    let (display, display_key) = canvas_display(app, &doc, output);
    let seen = app.canvases.get(&cache_key(id, output)).map(|c| (c.tex_revision, c.tex_preview_key));
    let damage = seen.and_then(|seen| damage_since(app, idx, seen, (revision, preview_key), display_key, last_damage)).filter(|_| !reduced);
    // The detail texture can lag the whole-document one (made or moved later): its own damage.
    let detail_seen = view.and_then(|v| {
        let c = app.canvases.get(&cache_key(id, output))?;
        c.detail.iter().find(|(k, _)| *k == v.key).map(|(_, d)| (d.revision, d.preview_key))
    });
    let detail_damage = match detail_seen {
        Some(s) if Some(s) == seen => damage,
        Some(s) => damage_since(app, idx, s, (revision, preview_key), display_key, last_damage),
        None => None,
    };
    let preview_key = preview_key ^ display_key;
    let cache = app.canvases.entry(cache_key(id, output)).or_insert(CanvasCache { scale: 1.0, ..Default::default() });
    if cache.tex_revision != revision || cache.texture.is_none() || cache.tex_preview_key != preview_key {
        let t0 = crate::gpu_canvas::now_ms();
        let factor = texture_factor([doc.size.width, doc.size.height], texture_side(ctx));
        let (w, h) = ((doc.size.width / factor).max(1), (doc.size.height / factor).max(1));
        let current = cache.texture.as_mut().filter(|t| t.size() == [w as usize, h as usize]);
        if let (Some(d), Some(t)) = (damage, current) {
            // Only what the edit or stroke touched: the reduced texture's pixels over it, with the
            // values the whole reduction gives them (factor 1 is the plain composite of `d`).
            let buf = photocraft_compose::render_reduced_damage(&doc, w, h, d);
            let r = buf.rect;
            if !r.is_empty() {
                let t1 = crate::gpu_canvas::now_ms();
                let image = display_image(display.as_deref(), &buf);
                // Partial uploads can disprove opacity. Once transparent, conservatively keep
                // the checker until a full upload proves the whole texture opaque again.
                cache.texture_opaque &= image.pixels.iter().all(|p| p.is_opaque());
                t.set_partial([r.x0 as usize, r.y0 as usize], image, canvas_texture_options(factor));
                let px = (r.width() as u64 * r.height() as u64).saturating_mul(u64::from(factor).pow(2));
                app.perf.record("rect", px, t1 - t0, crate::gpu_canvas::now_ms() - t1);
            }
        } else {
            // Reduced in bands straight from the compositor: no full-size composite in memory.
            let full = photocraft_compose::render_reduced(&doc, w, h);
            let t1 = crate::gpu_canvas::now_ms();
            let (img, scale) = (display_image(display.as_deref(), &full), 1.0 / factor as f32);
            cache.texture_opaque = img.pixels.iter().all(|p| p.is_opaque());
            match cache.texture.as_mut() {
                Some(t) if t.size() == img.size => t.set(img, canvas_texture_options(factor)),
                _ => cache.texture = Some(ctx.load_texture(format!("canvas-{}-{}", id.0, cache_key(id, output).1), img, canvas_texture_options(factor))),
            }
            cache.scale = scale;
            app.perf.record("full", doc.size.width as u64 * doc.size.height as u64, t1 - t0, crate::gpu_canvas::now_ms() - t1);
        }
        cache.tex_revision = revision;
        cache.tex_preview_key = preview_key;
    }
    let texture = cache.texture.as_ref()?.id();
    let scale = cache.scale;
    // Without a view (the Navigator's call) the views' detail textures stay as they are.
    let Some(view) = view else { return Some(CpuTextures { texture, scale, bounds, detail: None }) };
    let old = cache.detail.iter().position(|(k, _)| *k == view.key).map(|i| cache.detail.remove(i).1);
    let Some(plan) = detail_plan([doc.size.width, doc.size.height], texture_side(ctx), view.zoom, view.visible) else {
        return Some(CpuTextures { texture, scale, bounds, detail: None });
    };
    let t0 = crate::gpu_canvas::now_ms();
    let name = format!("canvas-detail-{}-{}", id.0, cache_key(id, output).1);
    let detail = update_detail(ctx, &doc, display.as_deref(), name, plan, old, detail_damage, (revision, preview_key));
    if detail.as_ref().is_some_and(|d| d.rendered) {
        app.perf.span("canvas detail", crate::gpu_canvas::now_ms() - t0);
    }
    let Some(mut detail) = detail else { return Some(CpuTextures { texture, scale, bounds, detail: None }) };
    detail.rendered = false;
    // Where its texels lie in the document: reduced texel t covers [t·W/w, (t+1)·W/w).
    let (w, h) = ((doc.size.width / plan.factor).max(1), (doc.size.height / plan.factor).max(1));
    let (sx, sy) = (doc.size.width as f32 / w as f32, doc.size.height as f32 / h as f32);
    let out = detail.out;
    let shown = (detail.texture.id(), [out.x0 as f32 * sx, out.y0 as f32 * sy, out.x1 as f32 * sx, out.y1 as f32 * sy]);
    cache.detail.push((view.key, detail));
    // Views that stopped asking (a closed window, a zoom out) give theirs up past a few.
    if cache.detail.len() > MAX_DETAIL_VIEWS {
        cache.detail.remove(0);
    }
    Some(CpuTextures { texture, scale, bounds, detail: Some(shown) })
}

/// Most CPU canvas views of one document on one display that keep a detail texture.
const MAX_DETAIL_VIEWS: usize = 4;

/// The detail texture for `plan` at document state `now` (revision, preview key with the display
/// key folded in): `old` as it is when current, updated over `damage` when only that changed
/// within the same region, or rendered again. `None` when the region holds no texels.
#[allow(clippy::too_many_arguments)]
fn update_detail(
    ctx: &egui::Context,
    doc: &Document,
    display: Option<&photocraft_engine::display_color::CanvasDisplay>,
    name: String,
    plan: DetailPlan,
    old: Option<DetailTexture>,
    damage: Option<DRect>,
    now: (u64, u64),
) -> Option<DetailTexture> {
    let (w, h) = ((doc.size.width / plan.factor).max(1), (doc.size.height / plan.factor).max(1));
    let options = canvas_texture_options(plan.factor);
    let (kept, spare) = match old {
        Some(d) if d.plan == plan => (Some(d), None),
        d => (None, d.map(|d| d.texture)),
    };
    if let Some(mut d) = kept {
        if (d.revision, d.preview_key) == now {
            return Some(d);
        }
        // An edit or a stroke step in view: only the texels it touched.
        if let Some(dmg) = damage {
            let dmg = dmg.intersect(&plan.region);
            let buf = (!dmg.is_empty()).then(|| photocraft_compose::render_reduced_damage(doc, w, h, dmg));
            let fits = buf.as_ref().is_none_or(|b| d.out.contains_rect(&b.rect));
            if fits {
                if let Some(b) = buf.filter(|b| !b.rect.is_empty()) {
                    let at = [b.rect.x0.abs_diff(d.out.x0) as usize, b.rect.y0.abs_diff(d.out.y0) as usize];
                    d.texture.set_partial(at, display_image(display, &b), options);
                    d.rendered = true;
                }
                (d.revision, d.preview_key) = now;
                return Some(d);
            }
        }
        return render_detail(ctx, doc, display, name, plan, Some(d.texture), now);
    }
    render_detail(ctx, doc, display, name, plan, spare, now)
}

/// [`update_detail`]'s whole render of `plan`'s region, into `texture` when it is the same size.
fn render_detail(
    ctx: &egui::Context,
    doc: &Document,
    display: Option<&photocraft_engine::display_color::CanvasDisplay>,
    name: String,
    plan: DetailPlan,
    texture: Option<egui::TextureHandle>,
    now: (u64, u64),
) -> Option<DetailTexture> {
    let (w, h) = ((doc.size.width / plan.factor).max(1), (doc.size.height / plan.factor).max(1));
    let options = canvas_texture_options(plan.factor);
    let buf = photocraft_compose::render_reduced_damage(doc, w, h, plan.region);
    let out = buf.rect;
    if out.is_empty() {
        return None;
    }
    let img = display_image(display, &buf);
    let texture = match texture {
        Some(mut t) if t.size() == img.size => {
            t.set(img, options);
            t
        }
        _ => ctx.load_texture(name, img, options),
    };
    Some(DetailTexture { texture, plan, out, revision: now.0, preview_key: now.1, rendered: true })
}

/// What changed since a canvas cache showed (`revision`, `preview key`) `seen`, when only a
/// rectangle did: the last edit's damage, or the live stroke's dabs since then. Cached keys have
/// the colour display's key folded in (`^ display_key`); `now`'s is still raw.
pub(crate) fn damage_since(app: &PhotocraftApp, idx: usize, seen: (u64, u64), now: (u64, u64), display_key: u64, last_damage: Option<DRect>) -> Option<DRect> {
    // A brush stroke committed with the pixels its live preview already showed: only the steps
    // this cache hadn't shown yet (usually nothing), not the stroke's whole bounding box.
    if seen.0 + 1 == now.0
        && let Some(st) = app.session.documents().get(idx)
        && let Some(c) = app.committed_stroke.as_ref().filter(|c| c.doc == st.doc.id && c.revision == now.0)
        && let Some(r) = c.since(seen.1 ^ display_key)
    {
        let r = if c.relayout.is_empty() {
            r
        } else if r.is_empty() {
            c.relayout
        } else {
            r.union(&c.relayout)
        };
        return Some(if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) });
    }
    // Every revision since the cache showed `seen` (two keystrokes typed in one frame are two):
    // what they changed together, when each one's area is known.
    if seen.1 == now.1 ^ display_key && seen.0 < now.0 {
        let st = app.session.documents().get(idx)?;
        return st.damage_since(seen.0).map(|r| if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) });
    }
    if seen.0 == now.0
        && let Some(st) = app.session.documents().get(idx)
        && let Some(r) = crate::type_transform::damage(app, st.doc.id, now.0, seen.1 ^ display_key, now.1)
    {
        return Some(if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) });
    }
    // Into and out of the Free Transform box's preview: the layers it hides, where they draw.
    if let Some(st) = app.session.documents().get(idx)
        && let Some(r) = crate::transform_tool::damage(app, st.doc.id, (seen.0, seen.1 ^ display_key), now)
    {
        return Some(if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) });
    }
    // Between Layer Style previews (and the document): the styled layer's area, effects included.
    if seen.0 == now.0
        && let Some(st) = app.session.documents().get(idx)
        && let Some(r) = crate::layer_style::switch_region(app, st.doc.id, now.0, seen.1 ^ display_key, now.1)
    {
        return Some(r);
    }
    // Between an adjustment dialog's previews (and the document): the target's area.
    if seen.0 == now.0
        && let Some(st) = app.session.documents().get(idx)
        && let Some(r) = crate::adjust_preview::switch_region(app, st.doc.id, now.0, seen.1 ^ display_key, now.1)
    {
        return Some(r);
    }
    // Between a Properties-panel adjustment-layer drag's previews (and the document): the
    // layer's area. Without this every parameter value recomposited the whole document (#6839).
    if seen.0 == now.0
        && let Some(st) = app.session.documents().get(idx)
        && let Some(r) = crate::adjust_preview::live_switch_region(app, st.doc.id, now.0, seen.1 ^ display_key, now.1)
    {
        return Some(r);
    }
    // Between a Move drag's offsets: where the moving layers were and are (Auto-Select's pick
    // at the press changes no pixels).
    if (seen.0 == now.0 || (seen.0 + 1 == now.0 && last_damage.is_some_and(|r| r.is_empty())))
        && let Some(st) = app.session.documents().get(idx)
        && let Some(r) = crate::move_ui::damage(app, st.doc.id, now.0, seen.1 ^ display_key, now.1)
    {
        return Some(if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) });
    }
    // Between a Patch drag's previews: the areas they healed.
    if seen.0 == now.0
        && let Some(st) = app.session.documents().get(idx)
        && let Some(r) = crate::patch_preview::damage(app, st.doc.id, now.0, seen.1 ^ display_key, now.1)
    {
        return Some(if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) });
    }
    // Between Vanishing Point stamp previews (and the document): the areas the strokes painted.
    if seen.0 == now.0
        && let Some(st) = app.session.documents().get(idx)
        && let Some(r) = crate::vp_ui::damage(app, st.doc.id, now.0, seen.1 ^ display_key, now.1)
    {
        return Some(if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) });
    }
    // Between hovered blend modes (and the document): where the layer's blending shows.
    if seen.0 == now.0
        && let Some(st) = app.session.documents().get(idx)
        && let Some(r) = crate::blend_preview::damage(app, st.doc.id, now.0, seen.1 ^ display_key, now.1)
    {
        return Some(if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) });
    }
    // Between hovered fonts (and the document): the text layer's old/new ink bounds.
    if seen.0 == now.0
        && let Some(st) = app.session.documents().get(idx)
        && let Some(r) = crate::type_font_preview::damage(app, st.doc.id, now.0, seen.1 ^ display_key, now.1)
    {
        return Some(if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) });
    }
    // Back to the document from a dropped stroke's preview: where it drew.
    if seen.0 == now.0
        && let Some(st) = app.session.documents().get(idx)
        && let Some(d) = app.dropped_stroke.as_ref().filter(|d| d.doc == st.doc.id && d.revision == now.0)
        && let Some(r) = d.since(seen.1 ^ display_key)
    {
        return Some(if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) });
    }
    let l = live_stroke(app, idx).filter(|l| seen.0 == now.0 && l.display_key() == now.1)?;
    let r = l.since(seen.1 ^ display_key)?;
    Some(if r.is_empty() { r } else { r.inflate(effect_reach(&l.stroke.doc().layers)) })
}

/// Document `doc`'s canvas caches showed a preview that the edit just committed reproduces
/// (`was_preview` tells its keys): count it as the document itself, so the commit's damage rect
/// refreshes only that area instead of everything.
pub(crate) fn shown_as_document(app: &mut PhotocraftApp, doc: photocraft_doc::DocId, was_preview: impl Fn(u64) -> bool) {
    let Some(d) = app.session.documents().iter().find(|st| st.doc.id == doc).map(|st| st.doc.clone()) else { return };
    if let Some(c) = app.channel_views.get_mut(&doc.0)
        && was_preview(c.preview_key)
    {
        c.preview_key = 0;
    }
    // Every display's cache of the document: the GPU state folds in the texture key, CPU
    // textures their display's key.
    let outputs: Vec<u32> = app.canvases.keys().filter(|k| k.0 == doc).map(|k| k.1).collect();
    for out in outputs {
        let (display, key) = canvas_display(app, &d, (out != 0 && out != GPU_OUTPUT).then_some(out));
        let gpu_key = texture_key(display.as_deref());
        let Some(c) = app.canvases.get_mut(&(doc, out)) else { continue };
        if was_preview(c.preview_key ^ gpu_key) {
            c.preview_key = gpu_key;
        }
        if was_preview(c.tex_preview_key ^ key) {
            c.tex_preview_key = key;
        }
        if let Some(t) = c.tiles.as_mut() {
            t.shown_as_document(|k| was_preview(k ^ key), key);
        }
    }
}

/// How far beyond an edit's damage rect the composite can change: layer effects (shadows, glows,
/// strokes, …) on the edited layer and on the groups around it reach that far.
pub(crate) fn effect_reach(layers: &[photocraft_doc::Layer]) -> i32 {
    layers
        .iter()
        .filter(|l| l.visible)
        .map(|l| {
            let own = if photocraft_compose::effects::has_effects(l) { photocraft_compose::effects::margin(l) } else { 0 };
            let inner = match &l.content {
                LayerContent::Group(g) => effect_reach(&g.children),
                _ => 0,
            };
            own + inner
        })
        .max()
        .unwrap_or(0)
}

/// GPU path: make sure document `idx` is current in the GPU canvas. Edits draw their damage;
/// unchanged lower-stack composites can be reused by the compositor inside that region.
/// Returns false if there is no GPU canvas.
///
/// `level` is the coarsest mip level the view samples (`gpu_canvas::lod_level` of its zoom):
/// large edits while zoomed out composite at that level, edits away from `visible` wait until
/// the view gets there, and both are brought to full size once the edits pause (`catch_up`,
/// which asks `ctx` for the frames it needs).
pub(super) fn ensure_gpu(app: &mut PhotocraftApp, idx: usize, visible: DRect, level: u32, sample_level: u32, ctx: &egui::Context) -> bool {
    ensure_gpu_once(app, idx, visible, level, sample_level, ctx, true)
}

/// [`ensure_gpu`]; `retry`: whether a Move preview the refresh didn't draw the way it counted on
/// may be drawn again in this frame as a moved copy (once: the copy is what the canvas draws
/// then, whatever it is; a retry that could recur redrew the page in a loop that never ended).
fn ensure_gpu_once(app: &mut PhotocraftApp, idx: usize, visible: DRect, level: u32, sample_level: u32, ctx: &egui::Context, retry: bool) -> bool {
    let Some(gpu) = app.gpu.clone() else { return false };
    let Some((revision, last_damage, id)) = app
        .session
        .documents()
        .get(idx)
        .map(|st| (st.revision, st.last_damage.map(|r| if r.is_empty() { r } else { r.inflate(effect_reach(&st.doc.layers)) }), st.doc.id))
    else {
        return false;
    };
    let (doc, raw_key) = display_doc(app, idx);
    let (display, _) = canvas_display(app, &doc, None);
    // Repeated pattern tiles sample the same texture, including pixels outside the unwrapped
    // viewport. Refresh the affected document region while Pattern Preview is enabled.
    let blend_visible = if app.ui.view.pattern_preview { doc.bounds() } else { visible };
    // The texture is shared by every display: only what it stores counts, not the monitor.
    let display_key = texture_key(display.as_deref());
    let seen = app.canvases.get(&(id, GPU_OUTPUT)).map(|c| (c.revision, c.preview_key));
    let mut damage = seen.and_then(|seen| damage_since(app, idx, seen, (revision, raw_key), display_key, last_damage));
    // A blend-mode preview redraws what the view shows; offscreen pixels wait for the view.
    if let Some(region) = damage {
        damage = Some(crate::blend_preview::clip_damage(app, id, revision, raw_key, region, blend_visible));
    }
    // To an adjustment dialog's preview: only what the view shows now (the rest as it moves there).
    if damage.is_some()
        && let Some(r) = seen.filter(|s| s.0 == revision).and_then(|s| crate::adjust_preview::switch_region(app, id, revision, s.1 ^ display_key, raw_key))
    {
        damage = Some(crate::adjust_preview::switch_damage(app, raw_key, r, visible));
    }
    let preview_key = raw_key ^ display_key;
    let size = [doc.size.width, doc.size.height];
    // A Move drag: the moving layers come from the pages already on the GPU, at the offset (set
    // every frame: catch-up and deferred refreshes draw with the current offset too).
    let translated = crate::move_ui::gpu_translations(app, idx);
    // The display set shows the document as it is (no preview, no Move drag drawn from offset
    // pages): it can be kept for a later view switch (`gpu_canvas::view_sets`).
    let plain = raw_key == 0 && translated.is_empty();
    gpu.set_translated(translated);
    let (moving, offset) = crate::move_ui::moving_ids(app, idx);
    // A Move drag and its release composite at the level the view samples, never the coarser
    // one large edits take while zoomed out: the layers that don't move stay sharp.
    let dragging = !moving.is_empty();
    gpu.set_moving(id.0, moving, offset);
    gpu.set_drag_level(id.0, sample_level);
    let level = if dragging || gpu.release_pending(id.0) { sample_level } else { level };
    let cache = app.canvases.entry((id, GPU_OUTPUT)).or_insert(CanvasCache { scale: 1.0, ..Default::default() });
    let present = cache.on_gpu && gpu.has(id.0, size);
    // Two fingers on the glass (touch_nav): the view keeps the levels it has while they pinch or
    // pan, a little softer when zoomed in past them, and the canvas composites nothing a finer
    // level would need until they lift. Compositing the view at full size mid-pinch (on a phone
    // GPU, the whole page's layers) stalled the gesture for whole frames; it now happens on the
    // first frame after, then the full-size refinement as usual.
    let gesture = crate::gpu_canvas::gesture_hold() && ctx.input(|i| i.multi_touch().is_some_and(|m| m.num_touches >= 2));
    // Then, until the view is sharp again: exactly what it shows, at the level it samples
    // (`sample_level`, not the coarser interactive one), in one composite and before any
    // background refinement, so the view is crisp soon after the fingers lift.
    let after_id = egui::Id::unique(("pc-gpu-after-gesture", id.0));
    if gesture {
        ctx.data_mut(|d| d.insert_temp(after_id, true));
    }
    let sharpen = !gesture && ctx.data(|d| d.get_temp::<bool>(after_id)).unwrap_or(false);
    let level = if gesture && present {
        level.max(gpu.view_floor(id.0, visible) as u32)
    } else if sharpen {
        sample_level
    } else {
        level
    };
    let need = crate::gpu_canvas::ViewNeed { visible, level, focus: sharpen };
    app.perf.gpu_phase = if gesture {
        "gesture"
    } else if sharpen {
        "sharpen"
    } else {
        ""
    };

    if present && cache.revision == revision && cache.preview_key == preview_key {
        if !plain {
            gpu.set_shows(id.0, None);
        }
        // An adjustment preview composited where the view was: catch up where it moved to.
        if let Some(r) = crate::adjust_preview::uncovered(app, id, raw_key, visible) {
            let r = gpu.refresh(id.0, &doc, Some(r), display.as_deref());
            app.perf.record(r.kind, r.px, r.composite_ms, r.upload_ms);
        }
        // A blend preview drawn where the view was: catch up where it moved to.
        if let Some(r) = crate::blend_preview::uncovered(app, id, revision, raw_key, blend_visible) {
            let r = gpu.refresh(id.0, &doc, Some(r), display.as_deref());
            app.perf.record(r.kind, r.px, r.composite_ms, r.upload_ms);
        }
        // Regions composited reduced or left for later: what the view shows now, then (once the
        // edits pause) the rest at full size, a piece per frame.
        // No refinement while a button is down: a press starts a drag (a release drawn from the
        // drag cache, refined on the next drag's press, composited its effects again there).
        let pressed = ctx.input(|i| i.pointer.any_down());
        let c = gpu.catch_up(id.0, &doc, display.as_deref(), need, !gesture && !sharpen && !pressed, ctx);
        app.perf.gpu_sharp = gpu.sharp_in(id.0, visible);
        if sharpen && gpu.current_in(id.0, visible, sample_level) {
            ctx.data_mut(|d| d.remove::<bool>(after_id));
        } else if sharpen {
            // The composite is on the GPU: look again next frame.
            ctx.request_repaint();
        }
        if c.px > 0 {
            app.perf.record(if c.refined { "gpu-refine" } else { "gpu-catch-up" }, c.px, c.composite_ms, 0.0);
        }
        // At the level a drag draws at (the view's): a cache made at the coarser level large edits
        // take while zoomed out was never one a drag could draw from.
        let ahead = crate::gpu_canvas::ViewNeed { level: sample_level, ..need };
        prepare_drag_ahead(app, &gpu, &doc, idx, ahead, display.as_deref(), plain && !gesture, ctx);
        if let Some(ms) = c.again_ms {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(ms.max(0.0) / 1000.0));
        }
        if !gpu.has(id.0, size)
            && let Some(cache) = app.canvases.get_mut(&(id, GPU_OUTPUT))
        {
            // The catch-up failed and dropped the texture: redraw it next frame.
            cache.on_gpu = false;
            ctx.request_repaint();
        }
        return true;
    }
    // Display textures for a canvas this large would not fit the GPU: the reduced CPU canvas
    // draws it (checked before the memory budget, which walks the history, every frame).
    if !gpu.fits_canvas(&doc) {
        return false;
    }
    let partial = present && damage.is_some();
    if partial
        && crate::gpu_canvas::PACE_COMPOSITES
        && crate::gpu_canvas::reduced_refreshes()
        && let Some(r) = damage.filter(|r| !r.is_empty())
        && !gpu.release_pending(id.0)
        && gpu.busy()
    {
        // The last composite is still on the GPU: this edit waits for it (catch_up draws it on
        // the frame after), so frames don't queue up behind the pointer. Not a Move drag's
        // release: its frame comes from the drag cache in one draw, sharp, in this frame.
        gpu.defer(id.0, r);
        gpu.wake_when_done(ctx);
        gpu.set_shows(id.0, plain.then(|| (doc.clone(), display_key)));
        if let Some(cache) = app.canvases.get_mut(&(id, GPU_OUTPUT)) {
            cache.revision = revision;
            cache.preview_key = preview_key;
        }
        return true;
    }
    // A change of layer visibility alone (a named view applied, Capikoma request 17): a set kept
    // from when the document last looked like this takes the display set's place in this frame,
    // or the set is kept as it was before the change is drawn into it. Any other edit drops the
    // kept sets: they show the document as it no longer is.
    if present && plain && seen.is_some_and(|s| s.0 != revision) {
        let shown = gpu.shows(id.0);
        if shown.as_ref().is_some_and(|(d, k)| *k == display_key && (std::sync::Arc::ptr_eq(d, &doc) || crate::gpu_canvas::same_pixels(d, &doc))) {
            // New revisions that draw nothing (a selection, a view defined again, a rename): the
            // set already shows them. Several such steps between two frames used to redraw the
            // whole page, as their damage can't be summed.
            gpu.set_shows(id.0, Some((doc.clone(), display_key)));
            if let Some(cache) = app.canvases.get_mut(&(id, GPU_OUTPUT)) {
                cache.revision = revision;
                cache.preview_key = preview_key;
            }
            return true;
        }
        if shown.as_ref().is_some_and(|(d, k)| *k == display_key && crate::gpu_canvas::visibility_only(d, &doc)) {
            if gpu.switch_view(id.0, &doc, display_key) == crate::gpu_canvas::ViewSwitch::Restored {
                app.perf.record("view-set", 0, 0.0, 0.0);
                if let Some(cache) = app.canvases.get_mut(&(id, GPU_OUTPUT)) {
                    cache.revision = revision;
                    cache.preview_key = preview_key;
                    cache.on_gpu = true;
                    cache.texture = None;
                }
                // What the kept set left out of date where the view shows it is drawn in this
                // frame (never a frame with parts of the view at the other view's state); the
                // rest, and its full-size refinement, on the next frames.
                draw_view_now(app, &gpu, &doc, display.as_deref(), need, ctx);
                ctx.request_repaint();
                return true;
            }
        } else if gpu.view_sets(id.0) > 0 && !shown.as_ref().is_some_and(|(d, _)| crate::gpu_canvas::same_but_visibility(d, &doc)) {
            // An edit that draws (not a selection, a rename or a redefined view): the kept sets
            // show the document as it no longer is.
            gpu.drop_view_sets(id.0);
        }
    }
    gpu_budget(app, &gpu, idx, partial, need);
    let r = gpu.refresh_for(id.0, &doc, if partial { damage } else { None }, display.as_deref(), crate::gpu_canvas::reduced_refreshes().then_some(need));
    if gpu.filling(id.0) {
        // A page filling from blank (the page before it on screen meanwhile): the next pieces
        // on the next frame.
        ctx.request_repaint();
    } else if gpu.has_stale(id.0) {
        // What was left out of date is brought up to date on the following frames.
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(crate::gpu_canvas::REFINE_DELAY_MS / 1000.0));
    }
    if preview_needs_copy(app, idx, &r, raw_key, retry) {
        // The Move preview counted on drawing the layers from where they are (in place, or the
        // drag cache), which this refresh didn't: this frame (and the rest of the drag) from a
        // moved copy instead, in full, now. Handing the frame to the CPU canvas showed its tiles
        // as they were when it last drew (parts at older states).
        if let Some(cache) = app.canvases.get_mut(&(id, GPU_OUTPUT)) {
            cache.on_gpu = false;
        }
        return ensure_gpu_once(app, idx, visible, level, sample_level, ctx, false);
    }
    if r.kind == "lost" || r.kind == crate::gpu_canvas::REFRESH_OVER_BUDGET {
        // The device is gone (`gpu_status` then drops the GPU canvas) or the canvas is over the
        // texture budget: draw this frame on the CPU path.
        return false;
    }
    if let Some(e) = &r.fallback
        && app.perf.gpu_fallback.as_deref() != Some(e.as_str())
    {
        log::info!("{e}; using the CPU compositor");
    }
    app.perf.record(r.kind, r.px, r.composite_ms, r.upload_ms);
    app.perf.last_refresh_level = r.level;
    if r.kind == "full" && r.fallback.as_deref() != Some(crate::gpu_canvas::WARMING_UP) {
        let reason = r.fallback.clone().map(crate::render_path::CpuReason::Unsupported);
        crate::notices::slow_cpu_refresh(app, id.0, r.composite_ms + r.upload_ms, reason.as_ref());
    }
    if r.kind.starts_with("gpu") {
        app.perf.gpu_uploads = r.uploads;
    } else {
        app.perf.gpu_fallback = r.fallback;
    }
    gpu.set_shows(id.0, plain.then(|| (doc.clone(), display_key)));
    let Some(cache) = app.canvases.get_mut(&(id, GPU_OUTPUT)) else { return true };
    cache.revision = revision;
    cache.preview_key = preview_key;
    cache.on_gpu = true;
    cache.texture = None;
    true
}

/// Whether refresh `r` of document `idx` (preview key `raw_key`) didn't draw a Move preview the
/// way it counted on (the drag cache, or the layers in place on the GPU compositor): the preview
/// becomes a moved copy ([`crate::move_ui::gpu_lazy_failed`], [`crate::move_ui::in_place_failed`]).
/// Never on a frame's second try (`retry` off): what it drew then is the frame.
fn preview_needs_copy(app: &mut PhotocraftApp, idx: usize, r: &crate::gpu_canvas::Refresh, raw_key: u64, retry: bool) -> bool {
    retry && ((r.kind != crate::gpu_canvas::DRAG_CACHE_KIND && raw_key != 0 && crate::move_ui::gpu_lazy_failed(app))
        || (!r.kind.starts_with("gpu") && crate::move_ui::drawn_in_place(app, idx) && crate::move_ui::in_place_failed(app)))
}

/// The budget of an idle frame for making the drag cache ahead (milliseconds).
const DRAG_AHEAD_MS: f64 = 6.0;

/// With the Move tool and no drag, in the canvas's idle frames (`idle`: the document as it is on
/// screen): the drag cache for the layer a press would move, a piece at a time
/// (`gpu_canvas::above`), so a drag's first frame is drawn from it as the others are. With another
/// tool, the cache goes.
#[allow(clippy::too_many_arguments)]
fn prepare_drag_ahead(
    app: &mut PhotocraftApp,
    gpu: &crate::gpu_canvas::GpuCanvas,
    doc: &photocraft_doc::Document,
    idx: usize,
    need: crate::gpu_canvas::ViewNeed,
    display: Option<&photocraft_engine::display_color::CanvasDisplay>,
    idle: bool,
    ctx: &egui::Context,
) {
    if app.ui.tool != crate::state::Tool::Move {
        gpu.drop_drag_cache(doc.id.0);
        return;
    }
    // The page first: a page still filling in (just opened, or its size changed) has the frame's
    // work for what the view shows of it.
    if !idle || app.drag.is_some() || gpu.filling(doc.id.0) {
        return;
    }
    let ids = crate::move_ui::press_targets(app, idx);
    if ids.is_empty() {
        return;
    }
    let encode_srgb = display.is_some_and(|d| d.encode_srgb);
    if gpu.prepare_drag(doc, &ids, need.visible, need.level, encode_srgb, DRAG_AHEAD_MS) {
        ctx.request_repaint();
    }
}

/// Draw in this frame what the view shows of `doc` that its display set left out of date
/// (`GpuCanvas::catch_up`, no background refinement).
fn draw_view_now(
    app: &mut PhotocraftApp,
    gpu: &crate::gpu_canvas::GpuCanvas,
    doc: &photocraft_doc::Document,
    display: Option<&photocraft_engine::display_color::CanvasDisplay>,
    need: crate::gpu_canvas::ViewNeed,
    ctx: &egui::Context,
) {
    let c = gpu.catch_up(doc.id.0, doc, display, need, false, ctx);
    if c.px > 0 {
        app.perf.record("gpu-catch-up", c.px, c.composite_ms, 0.0);
    }
}

/// Point the wgpu compositor at what the view shows, and size its memory budget from GPU Memory,
/// or Memory Usage, the document's pixels and History (charged where the GPU shares the system's
/// memory), physical memory and the GPU's own: on full refreshes (pixels counted once per
/// structural change, not per brush dab) and whenever either preference changes.
fn gpu_budget(app: &mut PhotocraftApp, gpu: &crate::gpu_canvas::GpuCanvas, idx: usize, partial: bool, need: crate::gpu_canvas::ViewNeed) {
    let level = if crate::gpu_canvas::reduced_refreshes() { need.level } else { 0 };
    gpu.set_focus(Some(need.visible), level);
    // Memory Usage within the platform's cap (a browser tab's, `prefs::set_memory_cap`).
    let allowance = app.session.prefs().performance.history_budget_bytes() as u64;
    let Some(st) = app.session.documents().get(idx) else { return };
    let state = Some((st.doc.id.0, st.revision));
    if app.perf.gpu_budget_allowance == allowance && gpu.memory_budget().is_some() && (partial || app.perf.gpu_budget_state == state) {
        return;
    }
    let pixels = st.history.pixel_bytes(&st.doc) as u64;
    let budget = crate::gpu_canvas::memory_budget(allowance, pixels, crate::gpu_canvas::physical_memory());
    gpu.set_memory_budget(budget);
    app.perf.gpu_budget_mb = budget >> 20;
    app.perf.gpu_budget_allowance = allowance;
    app.perf.gpu_budget_state = state;
}

/// The document pixels a view shows, with a margin for filtering. Uses all four canvas corners
/// so a rotated camera still covers the visible tiles.
pub(super) fn visible_doc_rect(xf: &ViewXform) -> DRect {
    let r = xf.rect;
    let docs = [xf.to_doc(r.min), xf.to_doc(pos2(r.max.x, r.min.y)), xf.to_doc(r.max), xf.to_doc(pos2(r.min.x, r.max.y))];
    let mut x0 = docs[0][0];
    let mut y0 = docs[0][1];
    let mut x1 = x0;
    let mut y1 = y0;
    for d in docs {
        x0 = x0.min(d[0]);
        y0 = y0.min(d[1]);
        x1 = x1.max(d[0]);
        y1 = y1.max(d[1]);
    }
    let c = |v: f64| v.clamp(-1e9, 1e9) as i32;
    DRect::new(c(x0.floor()) - 2, c(y0.floor()) - 2, c(x1.ceil()) + 2, c(y1.ceil()) + 2)
}

/// Prioritize deferred redraw blocks visible at either the target or the animated display camera.
/// The displayed camera may still show old texture contents outside the target's visible area.
pub(super) fn redraw_focus(target: &ViewXform, displayed: &ViewXform) -> DRect {
    visible_doc_rect(target).union(&visible_doc_rect(displayed))
}

/// A CPU composite as the GPU canvas texture stores it (sRGB-encoded for linear documents).
pub(super) fn texture_buffer<'a>(
    display: Option<&photocraft_engine::display_color::CanvasDisplay>,
    buf: &'a photocraft_compose::Buffer,
) -> std::borrow::Cow<'a, photocraft_compose::Buffer> {
    match display {
        Some(d) => d.texture_buffer(buf),
        None => std::borrow::Cow::Borrowed(buf),
    }
}

/// `document.prewarmView`: draw named view `name` of document `idx` into a kept display set on
/// the GPU canvas, a slice per call (`gpu_canvas::view_sets`), so applying the view later shows it
/// in one frame. `Ok(true)` once it is drawn, `Ok(false)` while there is more to draw (or the
/// document's own set isn't there yet), `Err` when it can't be kept.
pub(crate) fn prewarm_view(app: &mut PhotocraftApp, idx: usize, name: &str) -> Result<bool, String> {
    let gpu = app.gpu.clone().ok_or("no GPU canvas")?;
    let st = app.session.documents().get(idx).ok_or("no such document")?;
    let view = photocraft_engine::doc_views_cmds::view_document(&st.doc, name).ok_or_else(|| format!("no view named \"{name}\""))?;
    if photocraft_engine::mode_cmds::display_document(&view).is_some() {
        return Err("a Duotone document's views are drawn when shown".into());
    }
    let size = [view.size.width, view.size.height];
    if !gpu.has(view.id.0, size) {
        return Ok(false);
    }
    let (display, _) = canvas_display(app, &view, None);
    let display_key = texture_key(display.as_deref());
    // Around the document's camera first (about a screen's worth), the rest after.
    let visible = app.ui.views.get(idx).map_or(view.bounds(), |v| {
        let half = 1200.0 / v.zoom.max(1e-3);
        let c = |x: f32| x.clamp(-1e9, 1e9) as i32;
        DRect::new(c(v.center[0] - half), c(v.center[1] - half), c(v.center[0] + half), c(v.center[1] + half))
    });
    gpu.prewarm_view_step(&std::sync::Arc::new(view), display.as_deref(), display_key, visible)
        .ok_or_else(|| "the view can't be kept on the GPU (no room in the canvas budget)".to_string())
}

pub(crate) fn retain_gpu_documents(app: &mut PhotocraftApp) {
    // Remove a closed adjustment owner's proxy before collecting its live GPU keys.
    crate::adjust_preview::retain_documents(app);
    super::tiles::retain_documents(app);
    if let Some(gpu) = &app.gpu {
        // Keep each document's texture plus its preview textures (filter preview, adjustment proxy);
        // retaining only document ids freed the previews every frame (blank canvas while previewing).
        let mut live: Vec<u64> = app.session.documents().iter().flat_map(|st| [st.doc.id.0, st.doc.id.0 ^ (1u64 << 61), st.doc.id.0 ^ (1u64 << 62), super::viewport_pages::stream_key(st.doc.id.0)]).collect();
        live.extend(crate::adjust_preview::gpu_keys(app));
        live.extend(super::tiles::gpu_keys(app));
        gpu.retain(&live);
    }
    // Page work for closed documents (or of a dropped GPU canvas) is cancelled.
    if app.gpu.is_none() {
        app.streams.clear();
    } else {
        let ids: Vec<_> = app.session.documents().iter().map(|st| st.doc.id).collect();
        app.streams.retain(|id, _| ids.contains(id));
    }
    // Upload markers must not outlive the resources they describe: native reopen can reuse
    // both the document ID and revision before the next frame while a preview dialog stays open.
    let documents = app.session.documents();
    if app.filter_preview.as_ref().is_some_and(|preview| !documents.iter().any(|st| st.doc.id == preview.key.doc)) {
        app.filter_preview = None;
    }
    if app.proxy_uploaded.is_some_and(|(doc, _)| !documents.iter().any(|st| st.doc.id == doc)) {
        app.proxy_uploaded = None;
        app.proxy = None;
    }
}
