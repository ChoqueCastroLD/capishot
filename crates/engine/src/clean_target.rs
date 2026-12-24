//! The layer a cleaning tool works on (the Remove tool, Remove with AI, Clean Selected Area with
//! AI) when it isn't told one: the active layer, or the page under it when that one holds no
//! pixels. Lettering leaves its text layer active, and the next thing to clean is on the page: the
//! tools refused, or offered to rasterize the text. (The Bubble Text Remover reads what is seen.)

use std::borrow::Cow;

use photocraft_doc::{Document, Layer, LayerContent, LayerId};
use photocraft_geom::Rect;
use serde_json::{Value, json};

use crate::Session;

/// The nearest pixel layer under `active` that is shown, may be painted and holds something at
/// `at`. `None` when `active` is a pixel layer itself, or there is none.
pub fn page_under(doc: &Document, active: LayerId, at: Option<(i32, i32)>) -> Option<LayerId> {
    if matches!(doc.layer(active)?.content, LayerContent::Raster(_)) {
        return None;
    }
    let mut stack = Vec::new();
    bottom_up(&doc.layers, &mut stack);
    let top = stack.iter().position(|id| *id == active)?;
    stack.get(..top)?.iter().rev().copied().find(|id| {
        let locks = doc.effective_locks(*id);
        let Some(LayerContent::Raster(s)) = doc.layer(*id).map(|l| &l.content) else { return false };
        let there = at.is_none_or(|(x, y)| !s.format().alpha || s.pixel(x, y).last().is_some_and(|a| *a > 0.0));
        there && !locks.all && !locks.pixels && crate::hidden_target::shown(doc, *id)
    })
}

/// [`page_under`] the active layer of the active document.
pub fn page(s: &Session, at: Option<(i32, i32)>) -> Option<LayerId> {
    let st = s.active()?;
    page_under(&st.doc, st.active_layer?, at)
}

/// `id` is a pixel layer with nothing on it in `area`, over others that have something there: one made
/// to clean on, apart from the page. It holds nothing to fill from, so what is seen does.
pub(crate) fn blank_over_page(doc: &Document, id: LayerId, area: Rect) -> bool {
    let has = |l: &Layer| l.surface().is_some_and(|s| s.has_tiles_in(area));
    let blank = doc.layer(id).is_some_and(|l| {
        matches!(&l.content, LayerContent::Raster(s) if s.format().alpha && s.default_pixel().last().is_some_and(|a| *a <= 0.0)) && !has(l)
    });
    blank && {
        let mut all = Vec::new();
        bottom_up(&doc.layers, &mut all);
        all.into_iter().any(|o| o != id && doc.layer(o).is_some_and(has) && crate::hidden_target::shown(doc, o))
    }
}

/// The layer a clean with params `p` that name none is for: the page, else the active layer.
pub fn target(s: &Session, p: &Value) -> Option<LayerId> {
    page(s, start(s, p)).or(s.active()?.active_layer)
}

/// Every layer from the bottom up, a group after what it holds.
fn bottom_up(list: &[Layer], out: &mut Vec<LayerId>) {
    for l in list {
        if let Some(children) = l.children() {
            bottom_up(children, out);
        }
        out.push(l.id);
    }
}

/// `p`, the params of a clean, naming the page when it names no layer and the active one holds no
/// pixels.
pub(crate) fn resolve<'a>(s: &Session, p: &'a Value) -> Cow<'a, Value> {
    let named = p.get("layer").is_some_and(|v| !v.is_null()) || crate::channel_cmds::is_channel_target(p);
    match page(s, start(s, p)).filter(|_| !named) {
        Some(id) => {
            let mut q = if p.is_null() { json!({}) } else { p.clone() };
            if let Some(q) = q.as_object_mut() {
                q.insert("layer".into(), json!(id.0));
            }
            Cow::Owned(q)
        }
        None => Cow::Borrowed(p),
    }
}

/// `enabled` of a clean: the active layer's answer, or the page under it.
pub(crate) fn or_page(s: &Session, active: std::result::Result<(), String>) -> std::result::Result<(), String> {
    active.or_else(|why| if page(s, None).is_some() { Ok(()) } else { Err(why) })
}

/// A point of what a clean is for: where its first stroke starts, else the middle of the selection.
fn start(s: &Session, p: &Value) -> Option<(i32, i32)> {
    let first = |v: &Value| {
        let q = v.as_array()?.first()?.as_array()?;
        Some((q.first()?.as_f64()?.floor() as i32, q.get(1)?.as_f64()?.floor() as i32))
    };
    if let Some(points) = p.get("points") {
        return first(points);
    }
    if let Some(stroke) = p.get("strokes").and_then(Value::as_array).and_then(|l| l.first()) {
        return first(stroke.get("points").unwrap_or(stroke));
    }
    let b = s.active()?.doc.selection.as_ref()?.content_bounds();
    (!b.is_empty()).then(|| ((b.x0 + b.x1) / 2, (b.y0 + b.y1) / 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A white page with a black blob, a text over it (active) and a hidden page copy between.
    fn lettered() -> (Session, LayerId, LayerId) {
        let mut s = Session::new();
        s.execute("file.new", json!({"width": 120, "height": 90, "background": "white"})).unwrap();
        let page = s.active().unwrap().active_layer.unwrap();
        s.execute("paint.stroke", json!({"points": [[60, 45]], "size": 12, "hardness": 100, "color": "#000000"})).unwrap();
        s.execute("layer.duplicate", json!({})).unwrap();
        s.execute("layer.hideLayers", json!({})).unwrap();
        let text = s.execute("type.create", json!({"text": "hi", "x": 10, "y": 30, "size": 14})).unwrap()["layer"].as_u64().unwrap();
        assert_eq!(s.active().unwrap().active_layer, Some(LayerId(text)));
        (s, page, LayerId(text))
    }

    fn dark(s: &Session, id: LayerId) -> bool {
        s.active().unwrap().doc.layer(id).unwrap().surface().unwrap().pixel(60, 45)[0] < 0.5
    }

    #[test]
    fn a_clean_with_a_text_active_is_for_the_page_under_it() {
        let (mut s, page, text) = lettered();
        let around = json!({"points": [[60, 45], [61, 45]], "size": 24});
        s.execute("paint.remove", around.clone()).unwrap();
        assert!(!dark(&s, page), "the page kept what was painted over");
        let st = s.active().unwrap();
        assert!(matches!(st.doc.layer(text).unwrap().content, LayerContent::Text(_)), "the text was rasterized");
        assert_eq!(st.active_layer, Some(text), "lettering goes on where it was");
        // The same from a group, or with the text in one.
        s.execute("edit.undo", json!({})).unwrap();
        s.execute("layer.new.groupFromLayers", json!({})).unwrap();
        assert_eq!(super::page(&s, Some((60, 45))), Some(page));
        s.execute("paint.remove", around).unwrap();
        assert!(!dark(&s, page));
    }

    #[test]
    fn a_blank_layer_made_to_clean_on_takes_what_is_seen() {
        let (mut s, page, _) = lettered();
        let clean = LayerId(s.execute("layer.new.layer", json!({})).unwrap()["layer"].as_u64().unwrap());
        let past = s.active().unwrap().history.past_len();
        s.execute("paint.remove", json!({"points": [[60, 45], [61, 45]], "size": 24})).unwrap();
        assert!(dark(&s, page), "the page stays as it was");
        let st = s.active().unwrap();
        let px = st.doc.layer(clean).unwrap().surface().unwrap().pixel(60, 45);
        assert!(px[3] > 0.9 && px[0] > 0.9, "white, on the new layer: {px:?}");
        assert_eq!(st.history.past_len(), past + 1);
        // With nothing under it there is nothing to fill from.
        let mut s = Session::new();
        s.execute("file.new", json!({"width": 60, "height": 40, "background": "transparent"})).unwrap();
        let past = s.active().unwrap().history.past_len();
        s.execute("paint.remove", json!({"points": [[20, 20]], "size": 8})).unwrap();
        assert_eq!(s.active().unwrap().history.past_len(), past);
    }

    #[test]
    fn only_a_page_that_can_take_the_clean() {
        let (mut s, page, text) = lettered();
        assert_eq!(super::page(&s, None), Some(page), "not the hidden copy");
        // A layer of patches with nothing there is no page.
        s.execute("layer.select", json!({"layer": page.0})).unwrap();
        let patches = LayerId(s.execute("layer.new.layer", json!({})).unwrap()["layer"].as_u64().unwrap());
        s.execute("layer.select", json!({"layer": text.0})).unwrap();
        assert_eq!(super::page(&s, Some((60, 45))), Some(page));
        s.execute("layer.setProps", json!({"layer": page.0, "locks": {"pixels": true}})).unwrap();
        assert_eq!(super::page(&s, Some((60, 45))), None, "locked");
        let refused = s.execute("paint.remove", json!({"points": [[60, 45]], "size": 24, "layer": text.0}));
        assert!(refused.is_err(), "asked for the text itself");
        // With pixels of its own, the active layer it is.
        s.execute("layer.select", json!({"layer": patches.0})).unwrap();
        assert_eq!(super::page(&s, None), None);
    }
}
