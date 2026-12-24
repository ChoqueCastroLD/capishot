//! `type.createInBubble`: type in the speech bubble under a point (the Bubble Type tool). The
//! bubble is found on the page without its type layers (`photocraft_typer::bubble_find`), its
//! body (the interior without the tail, as wide on both sides of an axis: [`about_an_axis`]) traced
//! and fitted with Béziers, and a type-in-path layer made in it: centred both ways, with the margin
//! (`inset`) given or automatic.

use photocraft_doc::Affine;
use photocraft_doc::text::{InPathAlign, TextShape};
use photocraft_doc::vector::Subpath;
use photocraft_typer::bubble::Mask;
use photocraft_typer::bubble_find::{self, Miss};
use serde_json::{Value, json};

use crate::commands::CommandSpec;
use crate::{EngineError, Result, Session};

const CMD: &str = "type.createInBubble";

/// How far (px) the fitted outline may stray from the traced body.
const FIT_TOLERANCE: f64 = 2.0;
/// Points on each side averaged to smooth the traced outline's pixel steps.
const SMOOTH: usize = 3;

fn bad(msg: impl Into<String>) -> EngineError {
    EngineError::BadParams { cmd: CMD.into(), msg: msg.into() }
}

/// The message for a point with no bubble (the UI shows "No bubble found here").
pub fn no_bubble(miss: Miss) -> EngineError {
    let why = match miss {
        Miss::Dark => "the point isn't on a light area",
        Miss::Edge => "the light area reaches the page edge",
        Miss::TooBig => "the light area is too large to be a bubble",
        Miss::TooSmall => "the area is too small for a line of text",
        Miss::NotBubble => "the area has no bubble outline",
        Miss::Beyond => "the light area reaches past the search window (pass a larger \"window\", or \"page\")",
    };
    EngineError::Other(format!("noBubble ({}): no bubble found here: {why}", miss.code()))
}

/// The body of the bubble at `(x, y)` as a closed path, document pixels.
pub fn bubble_path(s: &mut Session, x: i32, y: i32) -> Result<Subpath> {
    let page = crate::typer_place_cmds::page_image(s)?;
    let found = bubble_find::find(&page.img, page.area, (x, y)).map_err(no_bubble)?;
    let found = photocraft_typer::bubble_lobes::lobe_at(found, &page.img, page.area, (x, y));
    traced(&found.body)
}

/// A mask's outline, smoothed and fitted with Béziers into a closed path.
fn traced(m: &Mask) -> Result<Subpath> {
    let values: Vec<f32> = m.px.iter().map(|p| if *p { 1.0 } else { 0.0 }).collect();
    let rect = photocraft_geom::Rect::new(m.x0, m.y0, m.x0 + m.width as i32, m.y0 + m.height as i32);
    // The outer loop (the body has no holes; a stray piece would be smaller).
    let loops = photocraft_vector::trace::contours(&values, rect, 0.0);
    let area = |lp: &Vec<(f64, f64)>| (0..lp.len()).map(|i| lp[i].0 * lp[(i + 1) % lp.len()].1 - lp[(i + 1) % lp.len()].0 * lp[i].1).sum::<f64>().abs();
    let lp = loops.into_iter().max_by(|a, b| area(a).total_cmp(&area(b))).ok_or_else(|| no_bubble(Miss::TooSmall))?;
    // The pixel staircase smoothed (a circular moving average), then fitted with Béziers.
    let n = lp.len();
    let k = SMOOTH.min(n / 4);
    let smooth: Vec<[f64; 2]> = (0..n)
        .map(|i| {
            let (mut x, mut y) = (0.0, 0.0);
            for d in 0..=2 * k {
                let q = lp[(i + n + d - k) % n];
                (x, y) = (x + q.0, y + q.1);
            }
            let c = (2 * k + 1) as f64;
            [x / c, y / c]
        })
        .collect();
    let sub = photocraft_vector::trace::fit_trace(&smooth, FIT_TOLERANCE, true).ok_or_else(|| no_bubble(Miss::TooSmall))?;
    Ok(Subpath { op: Default::default(), ..sub })
}

/// The least share of a balloon's body that [`about_an_axis`] may keep.
const LEAST_KEPT: f64 = 0.7;

/// The part of a balloon's body that is as wide on one side of a vertical axis as on the other, for
/// the axis that keeps the most: its lines are centred on one axis, as a letterer centres them. In
/// the body itself each line goes to the balloon's middle at its own height, and in a balloon that
/// leans the text leans with it. `None` where that takes too much room (a crescent, an L).
fn about_an_axis(body: &Mask) -> Option<Mask> {
    let (w, rows) = (body.width, || body.px.chunks(body.width));
    let runs = |row: &[bool]| {
        let edge = |x: usize| x.checked_sub(1).is_some_and(|x| row[x]) != row.get(x).is_some_and(|p| *p);
        let edges: Vec<usize> = (0..=w).filter(|x| edge(*x)).collect();
        edges.chunks_exact(2).map(|e| (e[0], e[1])).collect::<Vec<_>>()
    };
    let mut kept = vec![0usize; w + 1];
    for (from, to) in rows().flat_map(runs) {
        (from..=to).for_each(|x| kept[x] += (x - from).min(to - x));
    }
    let axis = (0..=w).max_by_key(|x| kept[*x])?;
    let halves: Vec<usize> = rows().map(|row| runs(row).into_iter().find(|(from, to)| (*from..=*to).contains(&axis)).map_or(0, |(from, to)| (axis - from).min(to - axis))).collect();
    let piece = halves.split(|h| *h == 0).map(|rows| 2 * rows.iter().sum::<usize>()).max()?;
    if (piece as f64) < LEAST_KEPT * body.count() as f64 {
        return None;
    }
    let mut out = Mask::new(body.x0, body.y0, w, body.height)?;
    for (row, h) in out.px.chunks_mut(w).zip(halves) {
        row[axis - h..axis + h].fill(true);
    }
    Some(out)
}

/// What a click makes: type in a bubble, in a narration box, or floating point text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bubble,
    Narration,
    Floating,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Bubble => "bubble",
            Kind::Narration => "narration",
            Kind::Floating => "floating",
        }
    }

    fn parse(v: Option<&Value>) -> Result<Option<Kind>> {
        match v.and_then(Value::as_str) {
            None if v.is_none_or(Value::is_null) => Ok(None),
            Some("auto") => Ok(None),
            Some("bubble") => Ok(Some(Kind::Bubble)),
            Some("narration") => Ok(Some(Kind::Narration)),
            Some("floating") => Ok(Some(Kind::Floating)),
            _ => Err(bad(STYLE_VALUES)),
        }
    }

    fn from_name(n: &str) -> Option<Kind> {
        match n {
            "bubble" => Some(Kind::Bubble),
            "narration" => Some(Kind::Narration),
            "floating" => Some(Kind::Floating),
            _ => None,
        }
    }
}

const STYLE_VALUES: &str = "\"style\" must be \"auto\", \"bubble\", \"narration\", \"floating\", \"project:<role>\" or \"typer:<id>\"";

/// A style from another source than Bubble Type's own three: a role of the active font project
/// or a style of the TypeR library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StyleRef {
    Project(String),
    Typer(String),
}

impl StyleRef {
    /// `"project:<role>"` or `"typer:<id>"`; `None` for anything else.
    pub fn parse(v: &str) -> Option<StyleRef> {
        if let Some(r) = v.strip_prefix("project:").filter(|r| !r.is_empty()) {
            return Some(StyleRef::Project(r.to_string()));
        }
        v.strip_prefix("typer:").filter(|r| !r.is_empty()).map(|r| StyleRef::Typer(r.to_string()))
    }

    pub fn key(&self) -> String {
        match self {
            StyleRef::Project(r) => format!("project:{r}"),
            StyleRef::Typer(id) => format!("typer:{id}"),
        }
    }
}

/// The `"style"` param: a forced kind, a style from another source (the kind then found by
/// shape, as Auto does), or Auto.
fn parse_pick(v: Option<&Value>) -> Result<(Option<Kind>, Option<StyleRef>)> {
    if let Some(r) = v.and_then(Value::as_str).and_then(StyleRef::parse) {
        return Ok((None, Some(r)));
    }
    Ok((Kind::parse(v)?, None))
}

/// The TypeR library style with this id (its JSON id as text).
fn typer_style<'a>(s: &'a Session, id: &str) -> Option<&'a photocraft_typer::Style> {
    s.typer.state.library.styles.iter().find(|st| st.id.to_string() == id)
}

/// Whether `r` names a style that exists now (an active project's role, a library style).
pub fn ref_exists(s: &Session, r: &StyleRef) -> bool {
    match r {
        StyleRef::Project(role) => crate::font_projects::active(s).is_some_and(|p| p.role(role).is_some()),
        StyleRef::Typer(id) => typer_style(s, id).is_some(),
    }
}

/// A style's name as the picker and the cursor show it.
pub fn ref_name(s: &Session, r: &StyleRef) -> Option<String> {
    match r {
        StyleRef::Project(role) => crate::font_projects::active(s).and_then(|p| p.role(role).map(|r| r.name.clone())),
        StyleRef::Typer(id) => typer_style(s, id).map(|st| st.name.clone()),
    }
}

/// What Auto uses for a shape kind: the `"shapeStyles"` param's entry, else the active
/// project's Bubble Type mapping when it names another source ("typer:<id>", "project:<role>"
/// or a role id). `None`: the kind's own style.
fn shape_ref(s: &Session, p: &Value, kind: Kind) -> Result<Option<StyleRef>> {
    match p.get("shapeStyles") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m)) => {
            return match m.get(kind.name()) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(v)) if Kind::from_name(v).is_some() || v == "auto" => Ok(None),
                Some(Value::String(v)) => StyleRef::parse(v).map(Some).ok_or_else(|| bad(format!("\"shapeStyles.{}\": {STYLE_VALUES}", kind.name()))),
                Some(_) => Err(bad("\"shapeStyles\" values must be style names")),
            };
        }
        Some(_) => return Err(bad("\"shapeStyles\" must be {\"bubble|narration|floating\": style}")),
    }
    let Some(project) = crate::font_projects::active(s) else { return Ok(None) };
    Ok(project.bubble.get(kind.name()).and_then(|v| StyleRef::parse(v).or_else(|| project.role(v).is_some().then(|| StyleRef::Project(v.clone())))))
}

/// A project role's settings and font as the kind style's keys (over them).
fn apply_role(q: &mut Value, project: &crate::font_projects::Project, role: &str) {
    let Value::Object(m) = q else { return };
    let style = project.role_style(role);
    if style.contains_key("font") {
        // The role's font in its regular face: the kind style's face belongs to its own font.
        m.insert("fontStyle".into(), json!("Regular"));
        m.remove("fauxBold");
        m.remove("fauxItalic");
    }
    m.extend(style);
    if let Some(st) = project.role(role).and_then(|r| r.settings.stroke.as_ref()) {
        m.insert("stroke".into(), if st.width > 0.0 { json!({"width": st.width, "color": st.color}) } else { Value::Null });
    }
    // The role's layer effects (gradient, shadow, glow), made on the new layer with its stroke.
    let fx: Vec<Value> = project.role(role).map(|r| r.settings.effect_params()).unwrap_or_default().into_iter().map(|(k, p)| json!([k, p])).collect();
    if !fx.is_empty() {
        m.insert(ROLE_EFFECTS.into(), Value::Array(fx));
    }
}

/// The key [`apply_role`] passes the role's effects on in (`[[kind, params], …]`).
pub(crate) const ROLE_EFFECTS: &str = "__roleEffects";

/// The role effects [`apply_role`] put in `q`, as effects.
fn role_effects(q: &Value) -> Vec<photocraft_doc::Effect> {
    q.get(ROLE_EFFECTS)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|e| crate::layer_style::effect_from_params(e.get(0)?.as_str()?, e.get(1)?)).collect())
        .unwrap_or_default()
}

/// The keys of one style (`styles.<kind>`) over the command's own: character keys, "align",
/// "inset", "vertical" and "stroke".
fn style_params(p: &Value, kind: Kind) -> Result<Value> {
    let mut q = p.clone();
    if let Value::Object(m) = &mut q {
        for k in ["x", "y", "style", "styles"] {
            m.remove(k);
        }
        match p.get("styles").and_then(|st| st.get(kind.name())) {
            None | Some(Value::Null) => {}
            Some(Value::Object(o)) => m.extend(o.clone()),
            Some(_) => return Err(bad(format!("\"styles.{}\" must be an object", kind.name()))),
        }
        m.entry("align").or_insert(json!(if kind == Kind::Narration { "left" } else { "center" }));
    }
    Ok(q)
}

/// A style's `"stroke"`: `{"width": px, "color": "#rrggbb"}` (an outside layer-style stroke), or
/// `null`/`false`/absent for none.
fn stroke_param(q: &Value) -> Result<Option<photocraft_typer::psjson::Stroke>> {
    let v = match q.get("stroke") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => return Ok(None),
        Some(v) => v,
    };
    let width = v
        .get("width")
        .and_then(Value::as_f64)
        .filter(|w| w.is_finite() && (0.0..=250.0).contains(w))
        .ok_or_else(|| bad("\"stroke.width\" must be 0..=250 px"))?;
    let hex = v.get("color").and_then(Value::as_str).unwrap_or("#ffffff");
    let c = hex
        .strip_prefix('#')
        .filter(|h| h.len() == 6)
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .ok_or_else(|| bad("\"stroke.color\" must be \"#rrggbb\""))?;
    if width <= 0.0 {
        return Ok(None);
    }
    Ok(Some(photocraft_typer::psjson::Stroke { size: width, opacity: 100.0, color: [(c >> 16) as u8, (c >> 8) as u8, c as u8] }))
}

/// The narration box's path: the minimum-area rectangle around the box's inside.
fn box_path(mask: &Mask) -> Result<Subpath> {
    let (_, corners) = bubble_find::rectangularity(mask).ok_or_else(|| no_bubble(Miss::TooSmall))?;
    let knots = corners.iter().map(|&(x, y)| photocraft_doc::vector::Knot::corner(x, y)).collect();
    Ok(Subpath { closed: true, knots, op: Default::default() })
}

/// The bubble that opens onto a panel border or the gutter at `(x, y)`: the light area around the
/// lettering there, inside the lettering's box ([`photocraft_typer::text_cluster`]).
pub(crate) fn open_bubble(page: &crate::typer_place_cmds::support::PageImage, x: i32, y: i32) -> Option<bubble_find::Found> {
    let scale = bubble_find::ink_scale(&page.img, page.area, (x, y));
    let c = photocraft_typer::text_cluster::find_scaled(&page.img, page.area, (x, y), scale)?;
    let [bx0, by0, bx1, by1] = c.rect;
    let pw = page.area.width() as usize;
    let sub: Vec<[u8; 4]> = (by0..by1)
        .flat_map(|y| (bx0..bx1).map(move |x| (x, y)))
        .map(|(x, y)| page.img[(y - page.area.y0) as usize * pw + (x - page.area.x0) as usize])
        .collect();
    let area = photocraft_geom::Rect::new(bx0, by0, bx1, by1);
    match bubble_find::find_in_box(&sub, area, (x, y)) {
        Ok(f) if f.interior.count() * 6 > (bx1 - bx0) as usize * (by1 - by0) as usize => Some(f),
        _ => {
            let mut m = c.walls.clone();
            m.px.iter_mut().for_each(|v| *v = !*v);
            Some(bubble_find::Found { body: m.clone(), interior: m })
        }
    }
}

/// The bubble's path and kind at `(x, y)`: a box (rectangularity above
/// [`bubble_find::BOX_RECTANGULARITY`]) is narration, anything else a bubble. `want` forces one.
fn region_at(s: &mut Session, x: i32, y: i32, want: Option<Kind>) -> Result<(Kind, Subpath, f64, Option<f64>)> {
    let page = crate::typer_place_cmds::page_image(s)?;
    let found = match bubble_find::find(&page.img, page.area, (x, y)) {
        Ok(f) => f,
        // A bubble that opens onto the page edge (its edge a wall), or onto a panel border or
        // the gutter: the lettering's box bounds it (its sides walls); a box with no light
        // area to trace is the box itself.
        Err(miss) => match bubble_find::find_walled(&page.img, page.area, (x, y)) {
            Ok(f) => f,
            Err(_) => open_bubble(&page, x, y).ok_or_else(|| no_bubble(miss))?,
        },
    };
    // Two balloons drawn into one: the one clicked.
    let found = photocraft_typer::bubble_lobes::lobe_at(found, &page.img, page.area, (x, y));
    let lettering = photocraft_typer::bubble_lobes::lettering_height(&found.interior, &page.img, page.area);
    let rect = bubble_find::rectangularity(&found.interior).map_or(0.0, |(r, _)| r);
    let kind = want.unwrap_or(if rect > bubble_find::BOX_RECTANGULARITY { Kind::Narration } else { Kind::Bubble });
    let path = if kind == Kind::Narration { box_path(&found.interior)? } else { traced(about_an_axis(&found.body).as_ref().unwrap_or(&found.body))? };
    Ok((kind, path, rect, lettering))
}

/// A size that follows the page shrinks at most to this share of itself to fit its balloon.
const LEAST_FIT: f32 = 0.6;

/// Shrinks a type-in-path layer until its text has room and no line holds a single letter and a
/// hyphen, down to `least` of its size. Answers its size, and whether that's enough.
fn fit_size_of(s: &mut Session, id: photocraft_doc::LayerId, least: f32) -> Result<(f32, bool)> {
    let st = s.active().ok_or(EngineError::NoDocument)?;
    let dpi = st.doc.resolution_dpi;
    let Some(photocraft_doc::LayerContent::Text(t)) = st.doc.layer(id).map(|l| &l.content) else { return Err(EngineError::NoLayer(id)) };
    let first = t.char_runs().first().map_or(0.0, |r| r.style.size_pt);
    if !matches!(t.shape, TextShape::InPath { .. }) || first <= 0.0 {
        return Ok((first, true));
    }
    let mut t = t.clone();
    let scaled = |t: &photocraft_doc::TextLayer, k: f32| {
        let mut out = t.clone();
        for r in &mut out.runs {
            r.style.size_pt *= k;
            r.style.leading_pt = r.style.leading_pt.map(|l| l * k);
        }
        out.sync_summary();
        out
    };
    let poor = |t: &photocraft_doc::TextLayer| {
        let l = photocraft_text::shared().lock().unwrap_or_else(|e| e.into_inner()).layout(t, dpi);
        l.overflow || l.lines.iter().any(|ln| ln.hyphen && t.text.get(ln.range.clone()).is_some_and(|w| w.trim().chars().count() < 2))
    };
    let (mut k, mut fits) = (1.0, !poor(&t));
    let step = (1.0 / first).max(0.04);
    while !fits && k - step >= least {
        k -= step;
        fits = !poor(&scaled(&t, k));
    }
    if k < 1.0 {
        t = scaled(&t, k);
        s.edit("Text Style", |doc, _| {
            let (dpi, format) = (doc.resolution_dpi, doc.pixel_format());
            let l = doc.layer_mut(id).ok_or(EngineError::NoLayer(id))?;
            crate::type_cmds::refresh_at(dpi, format, &mut t);
            l.content = photocraft_doc::LayerContent::Text(t);
            Ok(())
        })?;
    }
    Ok((first * k, fits))
}

/// What a new text of this style gets with no size of its own and no lettering to go by (pt).
pub fn auto_size_preview(s: &Session, kind: &str) -> Option<f32> {
    let kind = match kind {
        "narration" => Kind::Narration,
        "floating" => Kind::Floating,
        _ => Kind::Bubble,
    };
    auto_size(s, kind, None).map(|v| v as f32)
}

fn fit_size(s: &mut Session, p: &Value) -> Result<Value> {
    let id = photocraft_doc::LayerId(p.get("layer").and_then(Value::as_u64).ok_or_else(|| bad("\"layer\" is required"))?);
    let least = p.get("least").and_then(Value::as_f64).map_or(LEAST_FIT, |v| v.clamp(0.1, 1.0) as f32);
    let (size, fits) = fit_size_of(s, id, least)?;
    Ok(json!({"layer": id.0, "size": size, "fits": fits}))
}

/// Text at this share of the page's height on a page, of its width on a long strip.
const PAGE_TEXT: f64 = 1.0 / 58.0;
const STRIP_TEXT: f64 = 1.0 / 28.0;
/// A strip: a page this many times taller than wide.
const STRIP: f64 = 2.2;
/// A capital's height over the font's size.
const CAP_OVER_SIZE: f64 = 0.72;

/// The size (pt) a new text has with no size of its own: that of the lettering in its balloon, if
/// it has some and it's not far off, else in proportion to the page. Points depend on the page's
/// resolution: a fixed number would be huge at 300 ppi and tiny on a large page at 72.
fn auto_size(s: &Session, kind: Kind, lettering: Option<f64>) -> Option<f64> {
    let doc = &s.active()?.doc;
    let (w, h) = (f64::from(doc.size.width), f64::from(doc.size.height));
    let base = if h > STRIP * w { w * STRIP_TEXT } else { h.min(1.5 * w) * PAGE_TEXT };
    let px = match (kind, lettering) {
        (Kind::Floating, _) => base * 1.25,
        (_, Some(l)) => (l / CAP_OVER_SIZE).clamp(base * 0.8, base * 1.6),
        (Kind::Narration, None) => base * 0.9,
        (_, None) => base,
    };
    Some((px * 72.0 / f64::from(doc.resolution_dpi).max(1.0)).max(4.0).round())
}

fn create_in_bubble(s: &mut Session, p: &Value) -> Result<Value> {
    let coord =
        |k: &str| p.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && v.abs() < 1e9).ok_or_else(|| bad("\"x\" and \"y\" must be document pixels"));
    let (fx, fy) = (coord("x")?, coord("y")?);
    let (x, y) = (fx.floor() as i32, fy.floor() as i32);
    let (want, picked) = parse_pick(p.get("style"))?;
    if p.get("inPath").is_some_and(|v| !v.is_null()) || p.get("box").is_some_and(|v| !v.is_null()) {
        return Err(bad("the bubble is the path: no \"inPath\" or \"box\""));
    }
    let area = match p.get("area") {
        None | Some(Value::Null) => None,
        Some(v) => Some(area_param(v)?),
    };
    // Every style is checked first, so a bad one fails whatever the click hits.
    for k in [Kind::Bubble, Kind::Narration, Kind::Floating] {
        if p.get("shapeStyles").is_some() {
            shape_ref(s, p, k)?;
        }
    }
    for k in [Kind::Bubble, Kind::Narration, Kind::Floating] {
        let q = style_params(p, k)?;
        crate::type_cmds::in_path_props(&q).map_err(bad)?;
        stroke_param(&q)?;
    }
    let region = match want {
        _ if area.is_some() => None,
        Some(Kind::Floating) => None,
        _ => match region_at(s, x, y, want) {
            Ok(r) => Some(r),
            // Auto: nothing to fill is floating text.
            Err(_) if want.is_none() => None,
            Err(e) => return Err(e),
        },
    };
    // A zone the person drew is a bubble's text unless a style says otherwise.
    let kind = if area.is_some() { want.unwrap_or(Kind::Bubble) } else { region.as_ref().map_or(Kind::Floating, |r| r.0) };
    let Chosen { mut q, typer, used, fallback } = chosen_style(s, p, kind, picked, want)?;
    let auto = q.get("size").and_then(Value::as_str) == Some("auto");
    if auto {
        let size = auto_size(s, kind, region.as_ref().and_then(|r| r.3));
        q["size"] = size.map_or(Value::Null, |v| json!(v));
    }
    let mut stroke = stroke_param(&q)?;
    let (inset, valign) = crate::type_cmds::in_path_props(&q).map_err(bad)?;
    let mut base = q.clone();
    if let Value::Object(m) = &mut base {
        for k in ["inset", "vertical", "stroke", ROLE_EFFECTS] {
            m.remove(k);
        }
        m.insert("x".into(), json!(fx));
        m.insert("y".into(), json!(fy));
    }
    let mut t = crate::type_cmds::new_text_layer(s, &base, CMD)?;
    if let Some(style) = &typer {
        stroke = apply_typer(s, &mut t, style)?;
    }
    if let Some([x, y, width, height]) = area {
        // Type in the rectangle as a path: its lines centred like a balloon's, not from the top.
        let corners = [(x, y), (x + width, y), (x + width, y + height), (x, y + height)];
        let knots = corners.iter().map(|&(cx, cy)| photocraft_doc::vector::Knot::corner(f64::from(cx), f64::from(cy))).collect();
        t.shape = TextShape::InPath { path: Subpath { closed: true, knots, op: Default::default() }, inset: inset.flatten(), valign: valign.unwrap_or(InPathAlign::Center) };
        t.transform = Affine::IDENTITY;
        t.sync_summary();
        let effects = role_effects(&q);
        let mut out = crate::type_cmds::add_type_layer_with(s, &base, t, |layer, mode| {
            crate::typer_place_cmds::set_stroke(layer, stroke.as_ref(), mode);
            layer.effects.items.extend(effects.into_iter().map(|e| e.in_mode(mode)));
        })?;
        out["style"] = json!(kind.name());
        if let Some(r) = &used {
            out["styleRef"] = json!(r.key());
            out["styleName"] = json!(ref_name(s, r));
        }
        return Ok(out);
    }
    match &region {
        Some((_, path, _, _)) => {
            t.shape = TextShape::InPath { path: path.clone(), inset: inset.flatten(), valign: valign.unwrap_or(InPathAlign::Center) };
            t.transform = Affine::IDENTITY;
        }
        None => {
            // Floating: point text whose line is centred on the click (the baseline a third of
            // the size below it).
            let dpi = s.active().map_or(72.0, |d| f64::from(d.doc.resolution_dpi));
            let px = f64::from(t.size_pt) * dpi / 72.0;
            t.transform = Affine::translate(fx, fy + px * 0.35);
        }
    }
    t.sync_summary();
    let effects = role_effects(&q);
    let mut out = crate::type_cmds::add_type_layer_with(s, &base, t, |layer, mode| {
        crate::typer_place_cmds::set_stroke(layer, stroke.as_ref(), mode);
        layer.effects.items.extend(effects.into_iter().map(|e| e.in_mode(mode)));
    })?;
    out["style"] = json!(kind.name());
    if let Some(r) = &used {
        out["styleRef"] = json!(r.key());
        out["styleName"] = json!(ref_name(s, r));
    }
    if let Some(missing) = fallback {
        // Said, not an error: the text still goes in, in the shape's own style.
        out["fallback"] = json!(missing);
    }
    if auto && region.is_some() && p.get("text").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty()) && let Some(id) = out.get("layer").and_then(Value::as_u64) {
        let (size, _) = fit_size_of(s, photocraft_doc::LayerId(id), LEAST_FIT)?;
        out["size"] = json!(size);
    }
    if let Some((_, path, rect, _)) = region {
        out["path"] = crate::vector_cmds::path_json(&photocraft_doc::vector::Path::new(vec![path]));
        out["rectangularity"] = json!((rect * 1000.0).round() / 1000.0);
    }
    Ok(out)
}

/// A zone `[x, y, width, height]` in document pixels.
fn area_param(v: &Value) -> Result<[f32; 4]> {
    let a = v.as_array().filter(|a| a.len() == 4).ok_or_else(|| bad("\"area\" must be [x, y, width, height]"))?;
    let n = |i: usize| a[i].as_f64().filter(|v| v.is_finite() && v.abs() < 1e9).map(|v| v as f32).ok_or_else(|| bad("\"area\" must be numbers"));
    let r = [n(0)?, n(1)?, n(2)?, n(3)?];
    if r[2] <= 0.0 || r[3] <= 0.0 {
        return Err(bad("\"area\" must have a size"));
    }
    Ok(r)
}

/// What a pick comes to for a text of `kind`.
struct Chosen {
    q: Value,
    typer: Option<photocraft_typer::Style>,
    used: Option<StyleRef>,
    fallback: Option<String>,
}

/// Another source's style: picked, or what Auto maps this shape to. One that is gone (a role the
/// active project lacks, a deleted library style) falls back to the kind's own.
fn chosen_style(s: &Session, p: &Value, kind: Kind, picked: Option<StyleRef>, want: Option<Kind>) -> Result<Chosen> {
    let mut q = style_params(p, kind)?;
    let chosen = match picked {
        Some(r) => Some(r),
        None if want.is_none() => shape_ref(s, p, kind)?,
        None => None,
    };
    let (mut fallback, mut typer) = (None, None);
    let used = match chosen {
        Some(r) if !ref_exists(s, &r) => {
            fallback = Some(r.key());
            None
        }
        Some(StyleRef::Project(role)) => {
            if let Some(project) = crate::font_projects::active(s) {
                apply_role(&mut q, &project, &role);
            }
            Some(StyleRef::Project(role))
        }
        Some(StyleRef::Typer(id)) => {
            typer = typer_style(s, &id).cloned();
            Some(StyleRef::Typer(id))
        }
        None => None,
    };
    Ok(Chosen { q, typer, used, fallback })
}

/// The TypeR style's character and paragraph settings over the whole text, as TypeR places it
/// (the kind keeps its margin and vertical placement). Returns its stroke.
fn apply_typer(s: &Session, t: &mut photocraft_doc::TextLayer, style: &photocraft_typer::Style) -> Result<Option<photocraft_typer::psjson::Stroke>> {
    let st = s.active().ok_or(EngineError::NoDocument)?;
    let opts = photocraft_typer::psjson::MapOptions {
        dpi: f64::from(st.doc.resolution_dpi),
        text_scale: s.typer.state.settings.text_scale,
        page_width: Some(f64::from(st.doc.size.width)),
        direction: s.typer.state.settings.direction,
    };
    let styled = crate::typer_place_cmds::support::styled(style, &opts, None, t.size_pt);
    let len = t.text.len();
    t.runs = vec![photocraft_doc::text::TextRun { len, style: styled.char_style.clone() }];
    t.paragraphs = vec![photocraft_doc::text::ParagraphRun { len, style: styled.paragraph.clone() }];
    if let Some(aa) = styled.antialias {
        t.antialias = aa;
    }
    Ok(styled.stroke)
}

/// `type.setBubbleStyle`: another of the tool's styles on a type layer it already holds. Its text,
/// shape and place stay; its character and paragraph style, stroke and (in a bubble) margin change.
fn set_bubble_style(s: &mut Session, p: &Value) -> Result<Value> {
    const SET: &str = "type.setBubbleStyle";
    let id = photocraft_doc::LayerId(p.get("layer").and_then(Value::as_u64).ok_or_else(|| bad("\"layer\" is required"))?);
    let (want, picked) = parse_pick(p.get("style"))?;
    let old = match s.active().ok_or(EngineError::NoDocument)?.doc.layer(id).map(|l| &l.content) {
        Some(photocraft_doc::LayerContent::Text(t)) => t.clone(),
        Some(_) => return Err(bad("the layer isn't type")),
        None => return Err(EngineError::NoLayer(id)),
    };
    let kind = want.unwrap_or(match old.shape {
        TextShape::InPath { .. } | TextShape::Box { .. } => Kind::Bubble,
        _ => Kind::Floating,
    });
    let Chosen { mut q, typer, used, .. } = chosen_style(s, p, kind, picked, want.or(Some(kind)))?;
    if q.get("size").and_then(Value::as_str) == Some("auto") {
        let size = auto_size(s, kind, None);
        q["size"] = size.map_or(Value::Null, |v| json!(v));
    }
    let mut stroke = stroke_param(&q)?;
    let (inset, valign) = crate::type_cmds::in_path_props(&q).map_err(bad)?;
    let effects = role_effects(&q);
    if let Value::Object(m) = &mut q {
        for k in ["inset", "vertical", "stroke", ROLE_EFFECTS, "x", "y", "box", "inPath"] {
            m.remove(k);
        }
        m.insert("text".into(), json!(old.text));
    }
    let mut t = crate::type_cmds::new_text_layer(s, &q, SET)?;
    if let Some(style) = &typer {
        stroke = apply_typer(s, &mut t, style)?;
    }
    t.shape = match old.shape.clone() {
        TextShape::InPath { path, inset: was, valign: at } => TextShape::InPath { path, inset: inset.unwrap_or(was), valign: valign.unwrap_or(at) },
        shape => shape,
    };
    t.transform = old.transform;
    t.perspective = old.perspective;
    t.warp = old.warp.clone();
    t.orientation = old.orientation;
    t.sync_summary();
    s.edit("Text Style", |doc, _| {
        let (dpi, format, mode) = (doc.resolution_dpi, doc.pixel_format(), doc.mode);
        let l = doc.layer_mut(id).ok_or(EngineError::NoLayer(id))?;
        crate::type_cmds::refresh_at(dpi, format, &mut t);
        l.content = photocraft_doc::LayerContent::Text(t);
        // The old style's outline goes with it.
        l.effects.items.retain(|e| !matches!(e, photocraft_doc::Effect::Stroke(_)));
        crate::typer_place_cmds::set_stroke(l, stroke.as_ref(), mode);
        l.effects.items.extend(effects.into_iter().map(|e| e.in_mode(mode)));
        Ok(())
    })?;
    let mut out = json!({"layer": id.0, "style": kind.name()});
    if let Some(r) = &used {
        out["styleRef"] = json!(r.key());
        out["styleName"] = json!(ref_name(s, r));
    }
    Ok(out)
}

pub fn specs() -> Vec<CommandSpec> {
    let mut v = bubble_specs();
    v.push(CommandSpec {
        id: "type.fitSize",
        label: "Text Style",
        menu: &[],
        shortcut: None,
        params: r#"{"layer": id, "least"?: 0.1..1 = 0.6}: shrinks type in a path until its text has room and no line holds a single letter and a hyphen, at most to that share of its size; answers {layer, size, fits}"#,
        enabled: |s| s.active().map(|_| ()).ok_or_else(|| "no document".to_string()),
        journal: true,
        run: fit_size,
    });
    v.push(CommandSpec {
        id: "type.setBubbleStyle",
        label: "Text Style",
        menu: &[],
        shortcut: None,
        params: r##"{"layer":id,"style":"bubble|narration|floating|project:<role>|typer:<id>","styles":{...}? (as type.createInBubble)}: another of Bubble Type's styles on a type layer; its text, shape and place stay"##,
        enabled: |s| s.active().map(|_| ()).ok_or_else(|| "no document".into()),
        journal: true,
        run: set_bubble_style,
    });
    v
}

fn bubble_specs() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "New Type in Bubble",
        menu: &[],
        shortcut: None,
        params: r##"{"x":px,"y":px (the click),"area":[x,y,w,h]? (a zone the person drew: a text box there, in the style, no bubble looked for),"style":"auto|bubble|narration|floating|project:<role>|typer:<id>"="auto" (project: a role of the active font project, its font and settings over the shape's style; typer: a TypeR library style, its text settings; the shape still found as for Auto),"shapeStyles":{"bubble|narration|floating":style}? (what Auto uses per shape found; default: the active project's Bubble Type mapping),"styles":{"bubble":{…},"narration":{…},"floating":{…}}? (each: character keys, "align", "inset":px|"auto", "vertical":"center|top", "stroke":{"width":px,"color":"#rrggbb"}|null; over the command's own keys),"text":str?, …character keys} → {"layer","bounds","style" (what was made),"styleRef"?,"styleName"? (the other source's style used),"fallback"? (the picked style that no longer exists: the shape's own was used),"path"? (the bubble's or box's path, document px),"rectangularity"?}. Auto: the light area around the point (found on the page without its type layers, outline gaps closed, a click on lettering or the outline still finds it) becomes type in a narration box when it is rectangular (area over its minimum rectangle above 0.92: a rectangle fit), else type in the bubble's traced body (the tail left out); with no bubble there, floating point text centred on the point. A forced "bubble" or "narration" with no bubble there is an error starting "noBubble" and creates nothing. One undo step"##,
        enabled: |s| s.active().map(|_| ()).ok_or_else(|| "no document".into()),
        journal: true,
        run: create_in_bubble,
    }]
}

#[cfg(test)]
mod lobe_and_size_tests {
    use super::*;

    /// Two circles of paper joined, with a black outline, on a grey page.
    fn joined(dpi: f64) -> Session {
        let mut s = Session::new();
        s.execute("file.new", json!({"width": 900, "height": 1400, "background": "#808080", "resolution": dpi})).unwrap();
        for (r, color) in [(156.0, "#000000"), (150.0, "#ffffff")] {
            for cx in [320.0, 560.0] {
                let points: Vec<[f64; 2]> = (0..96).map(|k| f64::from(k) * std::f64::consts::TAU / 96.0).map(|a: f64| [cx + r * a.cos(), 400.0 + r * a.sin()]).collect();
                s.execute("select.lasso", json!({"points": points, "mode": "add"})).unwrap();
            }
            s.execute("edit.fill", json!({"color": color})).unwrap();
            s.execute("select.deselect", json!({})).unwrap();
        }
        s
    }

    fn bounds(r: &Value) -> [f64; 2] {
        fn xs(v: &Value, out: &mut Vec<f64>) {
            match v {
                Value::Array(a) if a.len() == 2 && a[0].is_number() && a[1].is_number() => out.extend(a[0].as_f64()),
                Value::Array(a) => a.iter().for_each(|v| xs(v, out)),
                Value::Object(m) => m.values().for_each(|v| xs(v, out)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        xs(&r["path"], &mut found);
        [found.iter().copied().fold(f64::MAX, f64::min), found.iter().copied().fold(f64::MIN, f64::max)]
    }

    #[test]
    fn a_click_in_one_of_two_joined_balloons_is_in_that_one() {
        let mut s = joined(72.0);
        let left = s.execute(CMD, json!({"x": 300, "y": 400, "text": "A", "size": 20})).unwrap();
        let right = s.execute(CMD, json!({"x": 600, "y": 400, "text": "B", "size": 20})).unwrap();
        assert_eq!(left["style"], "bubble");
        let (l, r) = (bounds(&left), bounds(&right));
        assert!(l[1] <= 460.0, "the left one stops at the neck: {l:?} {left}");
        assert!(r[0] >= 420.0, "the right one starts there: {r:?}");
    }

    #[test]
    fn a_size_that_follows_the_page_shrinks_to_fit_its_balloon() {
        let mut s = joined(72.0);
        let long = "Esta frase es bastante larga para un globo tan chico, y sigue y sigue hasta que ya no entra en el espacio que tiene. ".repeat(3);
        let r = s.execute(CMD, json!({"x": 300, "y": 400, "text": long, "hyphenate": true, "styles": {"bubble": {"size": "auto"}}})).unwrap();
        let (base, got) = (auto_size(&s, Kind::Bubble, None).unwrap(), r["size"].as_f64().unwrap());
        assert!(got < base - 0.5 && got >= base * 0.59, "{got} of {base}");
        // A short text stays at its size.
        let r = s.execute(CMD, json!({"x": 600, "y": 400, "text": "Hola", "styles": {"bubble": {"size": "auto"}}})).unwrap();
        assert!((r["size"].as_f64().unwrap() - base).abs() < 0.01);
        // A size someone chose is theirs: nothing shrinks it by itself.
        let mut s = joined(72.0);
        let r = s.execute(CMD, json!({"x": 300, "y": 400, "text": long, "styles": {"bubble": {"size": 40}}})).unwrap();
        assert!(r.get("size").is_none());
        let out = s.execute("type.fitSize", json!({"layer": r["layer"]})).unwrap();
        assert!(out["size"].as_f64().unwrap() < 40.0, "unless asked: {out}");
    }

    #[test]
    fn with_no_size_of_its_own_text_follows_the_page_whatever_its_resolution() {
        let size_at = |dpi: f64| {
            let mut s = joined(dpi);
            let r = s.execute(CMD, json!({"x": 300, "y": 400, "text": "A", "styles": {"bubble": {"size": "auto"}}})).unwrap();
            let st = s.active().unwrap();
            let layer = st.doc.layer(photocraft_doc::LayerId(r["layer"].as_u64().unwrap())).unwrap();
            let photocraft_doc::LayerContent::Text(t) = &layer.content else { panic!("type") };
            f64::from(t.char_runs()[0].style.size_pt)
        };
        let (at_72, at_300) = (size_at(72.0), size_at(300.0));
        assert!((22.0..=26.0).contains(&at_72), "1400 / 58: {at_72}");
        assert!((4.0..=7.0).contains(&at_300), "the same pixels: {at_300}");
    }
}

#[cfg(test)]
mod tests {
    use photocraft_doc::{LayerContent, LayerId};
    use serde_json::json;

    use super::*;

    /// A zone drawn with the tool: a text box there, in the style, with no bubble to find; and a
    /// style changed afterwards keeps the text and its place, as one undo step.
    #[test]
    fn a_zone_gets_a_box_in_the_style_and_the_style_can_change() {
        let mut s = Session::new();
        s.execute("file.new", json!({"width": 400, "height": 300, "background": "white"})).unwrap();
        let styles = json!({"bubble": {"size": 20, "color": "#000000"}, "narration": {"size": 30, "color": "#ff0000", "stroke": {"width": 2, "color": "#ffffff"}}});
        let r = s.execute(CMD, json!({"x": 40, "y": 50, "area": [40, 50, 120, 80], "style": "auto", "styles": styles, "text": "HOLA"})).unwrap();
        assert_eq!(r["style"], "bubble");
        let id = photocraft_doc::LayerId(r["layer"].as_u64().unwrap());
        let text = |s: &Session| match &s.active().unwrap().doc.layer(id).unwrap().content {
            photocraft_doc::LayerContent::Text(t) => t.clone(),
            _ => panic!("type"),
        };
        let photocraft_doc::text::TextShape::InPath { path, valign, .. } = &text(&s).shape else { panic!("in a path") };
        assert_eq!(*valign, InPathAlign::Center, "centred, as in a balloon");
        let xs: Vec<f64> = path.knots.iter().map(|k| k.anchor.x).collect();
        assert_eq!((xs.iter().copied().fold(f64::MAX, f64::min), xs.iter().copied().fold(f64::MIN, f64::max)), (40.0, 160.0));
        assert_eq!(text(&s).size_pt, 20.0);
        let before = text(&s).shape;
        let past = s.active().unwrap().history.past_len();
        s.execute("type.setBubbleStyle", json!({"layer": id.0, "style": "narration", "styles": styles})).unwrap();
        assert_eq!(s.active().unwrap().history.past_len(), past + 1, "one step");
        let t = text(&s);
        assert_eq!((t.text.as_str(), t.size_pt), ("HOLA", 30.0));
        assert_eq!(t.shape, before, "its place stays");
        let strokes = |s: &Session| s.active().unwrap().doc.layer(id).unwrap().effects.items.iter().filter(|e| matches!(e, photocraft_doc::Effect::Stroke(_))).count();
        assert_eq!(strokes(&s), 1);
        s.execute("type.setBubbleStyle", json!({"layer": id.0, "style": "bubble", "styles": styles})).unwrap();
        assert_eq!(strokes(&s), 0, "the old outline goes");
        assert!(s.execute(CMD, json!({"x": 1, "y": 1, "area": [1, 1, 0, 5]})).is_err());
    }

    fn page() -> Session {
        let mut s = Session::new();
        s.execute("file.new", json!({"width": 600, "height": 400, "background": "white"})).unwrap();
        s
    }

    fn outlined(s: &mut Session, kind: &str, rect: [i32; 4], extra: Value) {
        let mut p = json!({"kind": kind, "rect": rect, "fill": "#ffffff", "stroke": {"width": 3, "color": "#000000"}});
        if let (Value::Object(m), Value::Object(e)) = (&mut p, extra) {
            m.extend(e);
        }
        s.execute("shape.create", p).unwrap();
    }

    fn shape_of(s: &Session, id: u64) -> TextShape {
        match &s.active().unwrap().doc.layer(LayerId(id)).unwrap().content {
            LayerContent::Text(t) => t.shape.clone(),
            _ => panic!("not a type layer"),
        }
    }

    /// The path's extent, sampled along its curves.
    fn knots_box(path: &Value) -> [f64; 4] {
        let ks = path["subpaths"][0]["knots"].as_array().unwrap();
        let pt = |v: &Value| (v[0].as_f64().unwrap(), v[1].as_f64().unwrap());
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for i in 0..ks.len() {
            let (a, c) = (&ks[i], &ks[(i + 1) % ks.len()]);
            let (p0, p1, p2, p3) = (pt(&a["anchor"]), pt(&a["out"]), pt(&c["in"]), pt(&c["anchor"]));
            for s in 0..=16 {
                let t = f64::from(s) / 16.0;
                let u = 1.0 - t;
                let f = |a: f64, b: f64, c: f64, d: f64| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
                let (x, y) = (f(p0.0, p1.0, p2.0, p3.0), f(p0.1, p1.1, p2.1, p3.1));
                b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
            }
        }
        b
    }

    /// A bubble cut by the page's edge: its edge is its wall, and the type goes in it.
    #[test]
    fn a_bubble_cut_by_the_page_edge_takes_type() {
        let mut s = page();
        outlined(&mut s, "ellipse", [-150, 80, 400, 240], json!({}));
        let r = s.execute(CMD, json!({"x": 100, "y": 200, "style": "bubble", "text": "Hi there", "size": 18})).unwrap();
        assert_eq!(r["style"], "bubble", "{r}");
        let b = knots_box(&r["path"]);
        assert!(b[0] >= -3.0 && b[2] <= 252.0 && b[1] >= 78.0 && b[3] <= 322.0, "inside the visible bubble: {b:?}");
    }

    /// Lettering with no outline around it at all (a caption open onto the gutter): the
    /// lettering's box takes the type, as a box.
    #[test]
    fn lettering_with_no_outline_takes_type_in_its_box() {
        let mut s = page();
        let bg = s.active().unwrap().doc.layers[0].id;
        s.execute("type.create", json!({"text": "OLD TEXT", "x": 380, "y": 200, "size": 24})).unwrap();
        s.execute("layer.mergeDown", json!({})).unwrap();
        assert_eq!(s.active().unwrap().active_layer, Some(bg));
        let r = s.execute(CMD, json!({"x": 400, "y": 192, "style": "auto", "text": "New", "size": 14})).unwrap();
        assert_eq!(r["style"], "narration", "{r}");
        let b = knots_box(&r["path"]);
        assert!(b[0] > 330.0 && b[2] < 560.0 && b[1] > 140.0 && b[3] < 240.0, "the lettering's box: {b:?}");
    }

    #[test]
    fn a_click_in_an_oval_makes_centred_type_in_its_shape() {
        let mut s = page();
        outlined(&mut s, "ellipse", [100, 80, 400, 240], json!({}));
        let steps = s.active().unwrap().history.past_len();
        let r = s.execute(CMD, json!({"x": 300, "y": 200, "text": "Hello there, this is a speech bubble.", "size": 18})).unwrap();
        assert_eq!(r["style"], "bubble");
        assert_eq!(s.active().unwrap().history.past_len(), steps + 1, "one undo step");
        let id = r["layer"].as_u64().unwrap();
        let TextShape::InPath { path, inset, valign } = shape_of(&s, id) else { panic!("type in a path") };
        assert_eq!((inset, valign), (None, InPathAlign::Center), "auto margin, centred");
        assert!(path.closed && path.knots.len() >= 4 && path.knots.len() <= 40, "a smooth path: {} knots", path.knots.len());
        let b = knots_box(&r["path"]);
        assert!((b[0] - 103.0).abs() < 4.0 && (b[2] - 497.0).abs() < 4.0 && (b[1] - 83.0).abs() < 4.0 && (b[3] - 317.0).abs() < 4.0, "{b:?}");
        let info = s.execute("type.info", json!({"layer": id})).unwrap();
        assert_eq!(info["paragraphs"][0]["style"]["align"], "Center");
        let ink = info["bounds"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect::<Vec<_>>();
        let (cx, cy) = ((ink[0] + ink[2]) / 2.0, (ink[1] + ink[3]) / 2.0);
        assert!((cx - 300.0).abs() < 25.0 && (cy - 200.0).abs() < 25.0, "centred: {ink:?}");
        // The margin re-wraps it.
        let lines = |s: &mut Session| s.execute("type.info", json!({"layer": id})).unwrap()["lines"].as_array().unwrap().len();
        let before = lines(&mut s);
        s.execute("type.edit", json!({"layer": id, "inset": 60})).unwrap();
        assert!(lines(&mut s) > before, "a wider margin, more lines");
        // Undo twice: no layer.
        s.execute("edit.undo", json!({})).unwrap();
        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.active().unwrap().doc.layer(LayerId(id)).is_none());
    }

    /// Each line went to the balloon's middle at its own height: in one that leans, a staircase.
    #[test]
    fn a_leaning_balloon_centres_its_lines_on_one_axis() {
        let mut s = page();
        let (lean, at) = (0.35_f64.sin_cos(), |t: f64| (190.0 * t.cos(), 95.0 * t.sin()));
        let knots: Vec<[f64; 2]> = (0..72)
            .map(|k| at(f64::from(k) * std::f64::consts::TAU / 72.0))
            .map(|(x, y)| [300.0 + x * lean.1 - y * lean.0, 200.0 + x * lean.0 + y * lean.1])
            .collect();
        let path = json!({"subpaths": [{"closed": true, "knots": knots}]});
        s.execute("shape.create", json!({"kind": "path", "path": path, "fill": "#ffffff", "stroke": {"width": 3, "color": "#000000"}})).unwrap();
        let r = s.execute(CMD, json!({"x": 300, "y": 200, "text": "They should really be more careful about it", "size": 26})).unwrap();
        let info = s.execute("type.info", json!({"layer": r["layer"]})).unwrap();
        let middles: Vec<f64> = info["lines"].as_array().unwrap().iter().map(|l| (l["x0"].as_f64().unwrap() + l["x1"].as_f64().unwrap()) / 2.0).collect();
        assert!(middles.len() >= 3, "{middles:?}");
        for m in &middles {
            assert!((m - 300.0).abs() < 6.0, "the lines' middles: {middles:?}");
        }
    }

    /// Where one axis would give up too much of it, the text keeps the whole balloon.
    #[test]
    fn a_crescent_keeps_its_whole_body() {
        let oval = |cx: i32, x: i32, y: i32| (f64::from(x - cx) / 90.0).hypot(f64::from(y - 100) / 90.0) < 1.0;
        let mask = |f: &dyn Fn(i32, i32) -> bool| {
            let mut m = Mask::new(0, 0, 220, 200).unwrap();
            m.px = (0..200).flat_map(|y| (0..220).map(move |x| (x, y))).map(|(x, y)| f(x, y)).collect();
            m
        };
        let whole = mask(&|x, y| oval(100, x, y));
        let kept = about_an_axis(&whole).unwrap();
        assert!(kept.count() * 100 > whole.count() * 98, "{} of {}", kept.count(), whole.count());
        assert!(about_an_axis(&mask(&|x, y| oval(100, x, y) && !oval(150, x, y))).is_none());
    }

    #[test]
    fn a_tailed_bubble_keeps_the_text_out_of_the_tail() {
        let mut s = page();
        let body = json!({"subpaths": [{"closed": true, "knots": [
            {"anchor": [300, 60], "in": [200, 60], "out": [400, 60], "smooth": true},
            {"anchor": [460, 160], "in": [460, 100], "out": [460, 220], "smooth": true},
            {"anchor": [360, 258], "in": [420, 252], "out": [360, 258]},
            [380, 360],
            {"anchor": [300, 260], "in": [300, 260], "out": [200, 260]},
            {"anchor": [140, 160], "in": [140, 220], "out": [140, 100], "smooth": true}]}]});
        s.execute("shape.create", json!({"kind": "path", "path": body, "fill": "#ffffff", "stroke": {"width": 3, "color": "#000000"}})).unwrap();
        let r = s.execute(CMD, json!({"x": 300, "y": 160, "text": "Tail", "inset": 8})).unwrap();
        let b = knots_box(&r["path"]);
        assert!(b[3] < 300.0, "the tail (down to y 360) is left out: {b:?}");
        assert!(b[0] < 150.0 && b[2] > 450.0, "{b:?}");
        let TextShape::InPath { inset, .. } = shape_of(&s, r["layer"].as_u64().unwrap()) else { panic!() };
        assert_eq!(inset, Some(8.0));
    }

    #[test]
    fn a_gap_in_the_outline_and_a_spiky_bubble() {
        let mut s = page();
        outlined(&mut s, "ellipse", [40, 80, 240, 200], json!({}));
        // A 3 px gap in the oval's left side.
        s.execute("shape.create", json!({"kind": "rect", "rect": [36, 178, 10, 3], "fill": "#ffffff"})).unwrap();
        assert!(s.execute(CMD, json!({"x": 160, "y": 180, "text": "Gap"})).is_ok(), "still a bubble");
        outlined(&mut s, "star", [320, 60, 260, 280], json!({"sides": 14, "starRatio": 0.75}));
        let r = s.execute(CMD, json!({"x": 450, "y": 200, "text": "BOOM!"})).unwrap();
        let b = knots_box(&r["path"]);
        assert!(b[2] - b[0] > 120.0 && b[3] - b[1] > 120.0, "{b:?}");
    }

    #[test]
    fn art_and_the_page_are_no_bubble() {
        let mut s = page();
        outlined(&mut s, "ellipse", [100, 80, 400, 240], json!({}));
        let layers = |s: &Session| s.active().unwrap().doc.walk().len();
        let (n, steps) = (layers(&s), s.active().unwrap().history.past_len());
        // A forced bubble or box with none there: an error, nothing made.
        for style in ["bubble", "narration"] {
            let e = s.execute(CMD, json!({"x": 20, "y": 20, "style": style})).unwrap_err().to_string();
            assert!(e.contains("noBubble") && e.contains("no bubble found here"), "{e}");
        }
        assert_eq!((layers(&s), s.active().unwrap().history.past_len()), (n, steps), "nothing created");
        // Mid-grey art with a light patch and no outline (text over art).
        let mut art = Session::new();
        art.execute("file.new", json!({"width": 400, "height": 300, "background": "#b4b4b4"})).unwrap();
        art.execute("shape.create", json!({"kind": "ellipse", "rect": [120, 90, 160, 120], "fill": "#fafafa"})).unwrap();
        assert!(art.execute(CMD, json!({"x": 200, "y": 150, "style": "bubble"})).unwrap_err().to_string().contains("noBubble"));
        // Auto there: floating point text centred on the click, in the floating style.
        let r = art
            .execute(CMD, json!({"x": 200, "y": 150, "text": "Fwoosh", "styles": {"floating": {"size": 36, "stroke": {"width": 4, "color": "#ffffff"}}}}))
            .unwrap();
        assert_eq!(r["style"], "floating");
        assert!(r.get("path").is_none());
        let id = LayerId(r["layer"].as_u64().unwrap());
        let doc = &art.active().unwrap().doc;
        let l = doc.layer(id).unwrap();
        let LayerContent::Text(t) = &l.content else { panic!() };
        assert!(matches!(t.shape, TextShape::Point));
        assert!(l.effects.items.iter().any(|e| matches!(e, photocraft_doc::Effect::Stroke(_))), "the white stroke");
        let b = r["bounds"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect::<Vec<_>>();
        assert!(((b[0] + b[2]) / 2.0 - 200.0).abs() < 12.0 && ((b[1] + b[3]) / 2.0 - 150.0).abs() < 14.0, "centred on the click: {b:?}");
        assert!(s.execute(CMD, json!({"x": "a", "y": 2})).is_err());
        assert!(s.execute(CMD, json!({"x": 1, "y": 2, "style": "huge"})).is_err());
        assert!(s.execute(CMD, json!({"x": 1, "y": 2, "styles": {"floating": {"stroke": {"width": -1}}}})).is_err());
    }

    /// The styles' line spacing applies: a set leading spaces the bubble's lines that far apart,
    /// Auto 120% of the size (across a paragraph break too).
    #[test]
    fn bubble_styles_line_spacing_applies() {
        let mut s = page();
        outlined(&mut s, "ellipse", [40, 40, 320, 240], json!({}));
        let gaps = |s: &Session, id: u64| {
            let st = s.active().unwrap();
            let LayerContent::Text(t) = &st.doc.layer(LayerId(id)).unwrap().content else { panic!("not a type layer") };
            let l = photocraft_text::shared().lock().unwrap().layout(t, st.doc.resolution_dpi);
            l.lines.windows(2).map(|w| w[1].baseline - w[0].baseline).collect::<Vec<_>>()
        };
        for (leading, want) in [(json!(40), 40.0f32), (json!("auto"), 24.0)] {
            let styles = json!({"bubble": {"size": 20, "leading": leading}});
            let r = s.execute(CMD, json!({"x": 200, "y": 160, "text": "One line\nAnother", "styles": styles})).unwrap();
            assert_eq!(r["style"], "bubble");
            let g = gaps(&s, r["layer"].as_u64().unwrap());
            assert!(!g.is_empty() && g.iter().all(|v| (v - want).abs() < 0.01), "{leading}: {g:?}");
            s.undo();
        }
    }

    /// A box is narration: type in its rectangle, in the narration style (left, from the top);
    /// a rounded box with small corners too; an oval and a spiky bubble are bubbles.
    #[test]
    fn boxes_are_narration_and_bubbles_are_bubbles() {
        let mut s = page();
        outlined(&mut s, "rect", [40, 40, 240, 120], json!({}));
        outlined(&mut s, "rect", [320, 40, 240, 120], json!({"radius": 10}));
        outlined(&mut s, "ellipse", [40, 200, 240, 160], json!({}));
        outlined(&mut s, "star", [330, 190, 230, 200], json!({"sides": 14, "starRatio": 0.75}));
        let styles = json!({"narration": {"align": "left", "vertical": "top", "caps": "all", "inset": 6}, "bubble": {"size": 14}});
        let make =
            |s: &mut Session, x: i32, y: i32| s.execute(CMD, json!({"x": x, "y": y, "text": "Some words here", "size": 12, "styles": styles.clone()})).unwrap();
        let boxed = make(&mut s, 160, 100);
        assert_eq!(boxed["style"], "narration", "{boxed}");
        let ks = boxed["path"]["subpaths"][0]["knots"].as_array().unwrap();
        assert_eq!(ks.len(), 4, "a rectangle fit");
        let b = knots_box(&boxed["path"]);
        assert!((b[0] - 43.0).abs() < 3.0 && (b[2] - 277.0).abs() < 3.0 && (b[1] - 43.0).abs() < 3.0 && (b[3] - 157.0).abs() < 3.0, "{b:?}");
        let TextShape::InPath { inset, valign, .. } = shape_of(&s, boxed["layer"].as_u64().unwrap()) else { panic!() };
        assert_eq!((inset, valign), (Some(6.0), InPathAlign::Top));
        let info = s.execute("type.info", json!({"layer": boxed["layer"]})).unwrap();
        assert_eq!(info["paragraphs"][0]["style"]["align"], "Left");
        assert_eq!(info["runs"][0]["style"]["caps"], "AllCaps", "{}", info["runs"][0]["style"]);
        assert_eq!(make(&mut s, 440, 100)["style"], "narration", "a rounded box");
        assert_eq!(make(&mut s, 160, 280)["style"], "bubble", "an oval");
        assert_eq!(make(&mut s, 445, 290)["style"], "bubble", "a spiky bubble");
        // Forced: the oval as narration gets its rectangle.
        let forced = s.execute(CMD, json!({"x": 160, "y": 280, "style": "narration", "text": "x"})).unwrap();
        assert_eq!((forced["style"].as_str(), forced["path"]["subpaths"][0]["knots"].as_array().map(Vec::len)), (Some("narration"), Some(4)));
    }

    /// A TypeR library style: JetBrains Mono 30 px, right-aligned, red, all caps, 2 px stroke.
    fn typer_style(s: &mut Session) -> String {
        let mut props = photocraft_typer::library::default_text_props();
        let ts = &mut props["layerText"]["textStyleRange"][0]["textStyle"];
        ts["fontName"] = json!("JetBrains Mono");
        ts["fontPostScriptName"] = json!("JetBrainsMono-Regular");
        ts["size"] = json!(30);
        ts["fontCaps"] = json!("allCaps");
        ts["color"] = json!({"red": 200, "green": 0, "blue": 0});
        props["layerText"]["paragraphStyleRange"][0]["paragraphStyle"]["alignment"] = json!("right");
        let stroke = json!({"enabled": true, "size": 2, "opacity": 100, "position": "outer", "color": {"r": 255, "g": 255, "b": 255}});
        let r = s.execute("typer.style.save", json!({"style": {"name": "Grito", "textProps": props, "stroke": stroke}})).unwrap();
        r["id"].as_str().map(str::to_string).unwrap_or_else(|| r["id"].to_string())
    }

    fn text_of(s: &Session, id: u64) -> photocraft_doc::TextLayer {
        match &s.active().unwrap().doc.layer(LayerId(id)).unwrap().content {
            LayerContent::Text(t) => t.clone(),
            _ => panic!("not a type layer"),
        }
    }

    /// A TypeR style picked: its font, size, case, colour, alignment and stroke, in the bubble
    /// found by shape (type in its path).
    #[test]
    fn a_typer_style_types_in_the_bubble() {
        let mut s = page();
        outlined(&mut s, "ellipse", [100, 80, 400, 240], json!({}));
        let id = typer_style(&mut s);
        let r = s.execute(CMD, json!({"x": 300, "y": 200, "text": "Hey", "style": format!("typer:{id}")})).unwrap();
        assert_eq!(
            (r["style"].as_str(), r["styleRef"].as_str(), r["styleName"].as_str()),
            (Some("bubble"), Some(format!("typer:{id}").as_str()), Some("Grito")),
            "{r}"
        );
        let layer = r["layer"].as_u64().unwrap();
        let t = text_of(&s, layer);
        assert!(matches!(t.shape, TextShape::InPath { .. }), "still in the bubble");
        let st = &t.runs[0].style;
        assert_eq!(st.font_family, "JetBrains Mono");
        assert!((st.size_pt - 30.0).abs() < 0.01, "{}", st.size_pt);
        assert_eq!(st.caps, photocraft_doc::text::Caps::AllCaps);
        assert!(st.color.c[0] > 0.7 && st.color.c[1] < 0.1, "{:?}", st.color);
        assert_eq!(t.paragraphs[0].style.align, photocraft_doc::text::TextAlign::Right);
        let l = s.active().unwrap().doc.layer(LayerId(layer)).unwrap();
        assert!(l.effects.items.iter().any(|e| matches!(e, photocraft_doc::Effect::Stroke(_))), "the style's stroke");
    }

    /// A project role picked: the role's font and settings over the shape's style.
    #[test]
    fn a_project_role_types_in_the_bubble() {
        let mut s = page();
        outlined(&mut s, "ellipse", [100, 80, 400, 240], json!({}));
        s.execute("fontProjects.create", json!({"name": "Serie"})).unwrap();
        s.execute("fontProjects.addFont", json!({"family": "JetBrains Mono", "role": "shout"})).unwrap();
        s.execute("fontProjects.setRole", json!({"role": "shout", "settings": {"sizePt": 26, "caps": "all", "stroke": {"width": 3, "color": "#ffffff"}}}))
            .unwrap();
        let r = s.execute(CMD, json!({"x": 300, "y": 200, "text": "No!", "style": "project:shout", "styles": {"bubble": {"size": 12}}})).unwrap();
        assert_eq!((r["style"].as_str(), r["styleRef"].as_str(), r["styleName"].as_str()), (Some("bubble"), Some("project:shout"), Some("Shout")), "{r}");
        let t = text_of(&s, r["layer"].as_u64().unwrap());
        assert_eq!(t.runs[0].style.font_family, "JetBrains Mono");
        assert!((t.runs[0].style.size_pt - 26.0).abs() < 0.01);
        assert_eq!(t.runs[0].style.caps, photocraft_doc::text::Caps::AllCaps);
    }

    /// A role's effects (the type bars' Efectos) come with it into the bubble's text, in the same step.
    #[test]
    fn a_project_role_brings_its_effects_into_the_bubble() {
        let mut s = page();
        outlined(&mut s, "ellipse", [100, 80, 400, 240], json!({}));
        s.execute("fontProjects.create", json!({"name": "Serie"})).unwrap();
        let settings = json!({"stroke": {"width": 3, "color": "#ffffff"}, "gradient": {"from": "#ff3b1f", "to": "#ffd23f"}, "glow": {"size": 6}});
        s.execute("fontProjects.setRole", json!({"role": "shout", "settings": settings})).unwrap();
        let past = s.active().unwrap().history.past_len();
        let r = s.execute(CMD, json!({"x": 300, "y": 200, "text": "No!", "style": "project:shout"})).unwrap();
        let st = s.active().unwrap();
        assert_eq!(st.history.past_len(), past + 1);
        let l = st.doc.layer(LayerId(r["layer"].as_u64().unwrap())).unwrap();
        let kinds: Vec<&str> = l.effects.items.iter().map(crate::layer_style::kind_of).collect();
        assert_eq!(kinds, ["stroke", "gradientOverlay", "outerGlow"], "{kinds:?}");
    }

    /// Auto with shapes mapped to other styles: a bubble found takes the TypeR style mapped to
    /// bubbles (the param, else the project's mapping); floating text keeps its own.
    #[test]
    fn auto_maps_a_shape_to_a_typer_style() {
        let mut s = page();
        outlined(&mut s, "ellipse", [100, 80, 400, 240], json!({}));
        let id = typer_style(&mut s);
        let map = json!({"bubble": format!("typer:{id}"), "floating": "floating"});
        let r = s.execute(CMD, json!({"x": 300, "y": 200, "text": "Hey", "shapeStyles": map})).unwrap();
        assert_eq!(r["styleRef"], json!(format!("typer:{id}")));
        assert_eq!(text_of(&s, r["layer"].as_u64().unwrap()).runs[0].style.font_family, "JetBrains Mono");
        let f = s.execute(CMD, json!({"x": 30, "y": 360, "text": "Fwoosh", "shapeStyles": map})).unwrap();
        assert_eq!(f["style"], "floating");
        assert!(f.get("styleRef").is_none(), "{f}");
        // Remembered in the project: used without the param.
        s.execute("fontProjects.create", json!({"name": "Serie"})).unwrap();
        s.execute("fontProjects.setMapping", json!({"bubble": {"bubble": format!("typer:{id}")}})).unwrap();
        let r = s.execute(CMD, json!({"x": 300, "y": 200, "text": "Hey"})).unwrap();
        assert_eq!(r["styleRef"], json!(format!("typer:{id}")));
        // A forced built-in kind ignores the mapping.
        let r = s.execute(CMD, json!({"x": 300, "y": 200, "text": "Hey", "style": "bubble"})).unwrap();
        assert!(r.get("styleRef").is_none());
        assert!(s.execute(CMD, json!({"x": 1, "y": 2, "shapeStyles": {"bubble": "huge"}})).is_err());
    }

    /// A style that is gone falls back to the shape's own, and says so.
    #[test]
    fn a_missing_style_falls_back_to_the_builtin() {
        let mut s = page();
        outlined(&mut s, "ellipse", [100, 80, 400, 240], json!({}));
        for missing in ["typer:nope", "project:shout"] {
            let r = s.execute(CMD, json!({"x": 300, "y": 200, "text": "Hey", "style": missing, "styles": {"bubble": {"font": "Inter", "size": 15}}})).unwrap();
            assert_eq!((r["style"].as_str(), r["fallback"].as_str()), (Some("bubble"), Some(missing)), "{r}");
            assert!(r.get("styleRef").is_none());
            let t = text_of(&s, r["layer"].as_u64().unwrap());
            assert!((t.runs[0].style.size_pt - 15.0).abs() < 0.01, "the built-in bubble style");
        }
    }

    /// Real pages (never committed): `CAPISHOT_BUBBLE_PAGES=<folder>` holding `<name>.png` (or any
    /// image Capishot opens) with `<name>.txt`, one `x y` click inside a bubble per line.
    #[test]
    fn bubble_text_hyphenates_when_asked() {
        let mut s = Session::new();
        s.execute("file.new", json!({"width": 400, "height": 300, "background": "white"})).unwrap();
        let r = s.execute("type.createInBubble", json!({"x": 100, "y": 100, "area": [50, 50, 90, 200], "text": "ESTERNOCLEIDOMASTOIDEO", "style": "bubble", "size": 24, "hyphenate": true})).unwrap();
        let t = text_of(&s, r["layer"].as_u64().unwrap());
        assert!(t.paragraphs[0].style.hyphenate);
        let lines = s.execute("type.info", json!({"layer": r["layer"]})).unwrap()["lines"].as_array().unwrap().clone();
        assert!(lines.len() > 1, "split: {lines:?}");
    }

    #[test]
    fn real_pages_from_the_environment() {
        let Ok(dir) = std::env::var("CAPISHOT_BUBBLE_PAGES") else { return };
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).expect("the pages folder") {
            let path = entry.expect("an entry").path();
            let Ok(clicks) = std::fs::read_to_string(path.with_extension("txt")) else { continue };
            if path.extension().is_some_and(|e| e == "txt") {
                continue;
            }
            let bytes = std::fs::read(&path).expect("the page");
            let mut s = Session::new();
            s.add_document(photocraft_io::import(&path.to_string_lossy(), &bytes).expect("an image").document, None);
            for line in clicks.lines().filter(|l| !l.trim().is_empty()) {
                let v: Vec<f64> = line.split_whitespace().filter_map(|n| n.parse().ok()).collect();
                let r = s.execute(CMD, json!({"x": v[0], "y": v[1], "text": "Test"}));
                assert!(r.is_ok(), "{}: {line}: {:?}", path.display(), r.err());
                checked += 1;
            }
        }
        eprintln!("{checked} bubbles on real pages");
    }
}
