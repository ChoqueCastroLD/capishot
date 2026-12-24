//! The chrome around the canvas (menu bar, options bar, status bar, toolbar, dock) holds still
//! while a tool is dragged on the canvas: nothing it shows changes until the gesture ends (the
//! stroke, move or selection commits on release). Laying it out every frame of the drag cost as
//! much as the tool itself on large layer stacks (the Layers, Properties and Color panels), so
//! while a canvas gesture runs, the frame repaints the shapes the chrome drew last time and
//! gives the canvas the area it had, instead of building the chrome again. The canvas area is a
//! child `Ui` with a fixed id, so the canvas's widget ids don't depend on what the chrome built.
//!
//! So does it on the frames of a selection's marching ants, ten a second for as long as there is a
//! selection ([`resting`]).
//!
//! A frame builds the chrome for real (and keeps its shapes) whenever anything it shows could
//! have changed: no gesture, the pointer outside the canvas, any input besides pointer moves, a
//! different window size, scale, theme, tool, document, revision, layer selection or status
//! line, an open dialog or menu, or every [`REFRESH_FRAMES`] frames.

use egui::epaint::ClippedShape;
use egui::{LayerId, Rect};

use crate::PhotocraftApp;

/// A long gesture still rebuilds the chrome this often (frames), so nothing can stay stale for
/// long.
pub const REFRESH_FRAMES: u32 = 30;

/// What the chrome drew last, and what it depended on.
#[derive(Default)]
pub struct State {
    snap: Option<Snapshot>,
    /// Frames repainted from the snapshot in a row.
    reused: u32,
}

impl State {
    /// This frame repaints the chrome from its snapshot (a canvas gesture is under way).
    pub fn is_frozen(&self) -> bool {
        self.reused > 0
    }
}

struct Snapshot {
    key: u64,
    layer: LayerId,
    /// What the chrome's panels left for the canvas.
    area: Rect,
    /// What the chrome painted, per layer: its own `Ui`'s and every area it showed (toolbar and
    /// dock flyouts, menus).
    shapes: Vec<(LayerId, Vec<ClippedShape>)>,
    /// Textures the chrome loaded through egui's loaders (icons): asked for again on every
    /// repainted frame, or the texture loader frees the ones no frame used.
    loads: Vec<Load>,
}

/// The identity of everything the chrome shows that a canvas gesture could change.
fn key(app: &PhotocraftApp, ctx: &egui::Context, ui: &egui::Ui, chrome: bool) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    chrome.hash(&mut h);
    let screen = ctx.content_rect();
    for v in [screen.min.x, screen.min.y, screen.max.x, screen.max.y, ctx.pixels_per_point(), ui.max_rect().width(), ui.max_rect().height()] {
        v.to_bits().hash(&mut h);
    }
    format!("{:?}{:?}{:?}", app.ui.theme, app.ui.tool, app.tool_override).hash(&mut h);
    app.ui.status.hash(&mut h);
    app.ui.status_error.hash(&mut h);
    app.ui.dialogs.len().hash(&mut h);
    app.ui.windows.len().hash(&mut h);
    app.session.active_index().hash(&mut h);
    app.session.documents().len().hash(&mut h);
    if let Some(st) = app.session.active() {
        st.doc.id.0.hash(&mut h);
        st.revision.hash(&mut h);
        st.active_layer.map(|l| l.0).hash(&mut h);
        st.selected_layers().len().hash(&mut h);
    }
    app.session.tools.brush.size.to_bits().hash(&mut h);
    h.finish()
}

/// Whether this frame may repaint the chrome from its snapshot: a gesture on the canvas with
/// the pointer over it, and nothing but pointer moves as input.
fn may_reuse(app: &PhotocraftApp, ctx: &egui::Context, layer: LayerId) -> bool {
    if app.canvas_gesture_tool(ctx).is_none() || app.ui.transform.is_some() || app.ui.text_edit.is_some() {
        return false;
    }
    // Only a gesture that started on the canvas of an open document: a press on the chrome
    // (menus, toolbar, panels) must keep its widgets laid out every frame until the release,
    // or egui loses the pressed widget and the click never happens (a real mouse moves a few
    // pixels between press and release).
    if app.session.active().is_none() {
        return false;
    }
    let canvas = app.last_canvas_rect;
    if !canvas.is_finite() || canvas.width() <= 0.0 || canvas.height() <= 0.0 {
        return false;
    }
    ctx.input(|i| {
        i.pointer.primary_down()
            && i.pointer.press_origin().is_some_and(|p| canvas.contains(p))
            && i.pointer.latest_pos().is_some_and(|p| canvas.contains(p))
            && i.events.iter().all(|e| matches!(e, egui::Event::PointerMoved(_) | egui::Event::MouseMoved(_)))
    }) && ctx
        .input(|i| i.pointer.press_origin())
        // The press landed on the chrome's own layer (the canvas), not on an area over it (a
        // toolbar or dock flyout).
        .is_some_and(|p| ctx.layer_id_at(p).is_none_or(|l| l == layer))
        && !ctx.any_popup_open()
        && !ctx.text_edit_focused()
}

/// Whether this frame is only a step of the marching ants: no input, nothing asked for a frame
/// sooner (an animation, a worker's result), and nothing on the chrome under the pointer, focused,
/// being typed in or showing a job's progress.
fn resting(app: &PhotocraftApp, ctx: &egui::Context) -> bool {
    app.session.active().is_some_and(|st| st.doc.selection.is_some())
        && app.ui.text_edit.is_none()
        && app.ui.transform.is_none()
        && !app.session.has_jobs()
        && !ctx.requested_repaint_last_pass()
        && !ctx.any_popup_open()
        && ctx.memory(|m| m.focused().is_none())
        && ctx.input(|i| {
            f64::from(i.unstable_dt) > crate::canvas::ANTS_STEP * 0.9
                && i.events.is_empty()
                && !i.pointer.any_down()
                && i.pointer.latest_pos().is_none_or(|p| app.last_canvas_rect.contains(p))
        })
}

/// Shows the chrome with `draw`, or repaints it from the last frame's shapes while a canvas
/// gesture runs (see the module docs). `chrome` is whether the frame may do that: false when the
/// chrome is hidden (screen modes) or when `draw` draws the canvas itself (a custom docking
/// workspace), whose tool would get no input on a repainted frame.
/// Returns the area left for the canvas.
pub fn show(app: &mut PhotocraftApp, ui: &mut egui::Ui, chrome: bool, draw: impl FnOnce(&mut PhotocraftApp, &mut egui::Ui)) -> Rect {
    let ctx = ui.ctx().clone();
    let key = key(app, &ctx, ui, chrome);
    let layer = ui.layer_id();
    if chrome
        && (may_reuse(app, &ctx, layer) || resting(app, &ctx))
        && app.chrome_freeze.reused < REFRESH_FRAMES
        && let Some(s) = app.chrome_freeze.snap.as_ref().filter(|s| s.key == key && s.layer == layer)
    {
        let area = s.area;
        let shapes = s.shapes.clone();
        for (uri, options, hint) in &s.loads {
            let _ = ctx.try_load_texture(uri, *options, *hint);
        }
        ctx.graphics_mut(|g| {
            for (id, shapes) in shapes {
                let list = g.entry(id);
                for c in shapes {
                    list.add(c.clip_rect, c.shape);
                }
            }
        });
        app.chrome_freeze.reused += 1;
        app.perf_counters.chrome_reused += 1;
        return area;
    }
    // Every layer the chrome may paint: its own and the areas it shows (known to egui from earlier
    // frames, or added while it draws).
    let layers = |ctx: &egui::Context| -> Vec<LayerId> {
        let mut v: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
        if !v.contains(&layer) {
            v.push(layer);
        }
        v
    };
    let before = layers(&ctx);
    let starts: Vec<(LayerId, usize)> = ctx.graphics(|g| before.into_iter().map(|l| (l, g.get(l).map_or(0, |p| p.all_entries().len()))).collect());
    install_recorder(&ctx);
    recording(|r| *r = Some(Vec::new()));
    draw(app, ui);
    let mut loads = recording(Option::take).unwrap_or_default();
    loads.sort_by(|a, b| a.0.cmp(&b.0));
    loads.dedup();
    let after = layers(&ctx);
    let shapes: Vec<(LayerId, Vec<ClippedShape>)> = ctx.graphics(|g| {
        after
            .into_iter()
            .filter_map(|l| {
                let start = starts.iter().find(|s| s.0 == l).map_or(0, |s| s.1);
                let new: Vec<ClippedShape> = g.get(l)?.all_entries().skip(start).cloned().collect();
                (!new.is_empty()).then_some((l, new))
            })
            .collect()
    });
    app.chrome_freeze.reused = 0;
    let area = ui.available_rect_before_wrap();
    app.chrome_freeze.snap = Some(Snapshot { key, layer, area, shapes, loads });
    area
}

type Load = (String, egui::TextureOptions, egui::load::SizeHint);

fn recorder() -> &'static wasm_sync::Mutex<Option<Vec<Load>>> {
    static R: std::sync::OnceLock<wasm_sync::Mutex<Option<Vec<Load>>>> = std::sync::OnceLock::new();
    R.get_or_init(Default::default)
}

fn recording<R>(f: impl FnOnce(&mut Option<Vec<Load>>) -> R) -> R {
    f(&mut recorder().lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

/// A texture loader that loads nothing: it notes the loads asked for while the chrome is built
/// and passes them on to the real loaders.
struct Recorder;

impl egui::load::TextureLoader for Recorder {
    fn id(&self) -> &str {
        "photocraft::chrome_freeze::Recorder"
    }
    fn load(&self, _ctx: &egui::Context, uri: &str, options: egui::TextureOptions, hint: egui::load::SizeHint) -> egui::load::TextureLoadResult {
        recording(|r| {
            if let Some(v) = r.as_mut() {
                v.push((uri.to_string(), options, hint));
            }
        });
        Err(egui::load::LoadError::NotSupported)
    }
    fn forget(&self, _uri: &str) {}
    fn forget_all(&self) {}
    fn byte_size(&self) -> usize {
        0
    }
}

fn install_recorder(ctx: &egui::Context) {
    let id = egui::Id::unique("photocraft-chrome-recorder");
    if ctx.data(|d| d.get_temp::<bool>(id)).is_none() {
        ctx.add_texture_loader(std::sync::Arc::new(Recorder));
        ctx.data_mut(|d| d.insert_temp(id, true));
    }
}

/// The canvas area's `Ui`: a child of `ui` over `area` with a fixed id (see the module docs).
pub fn canvas_ui(ui: &mut egui::Ui, area: Rect) -> egui::Ui {
    ui.new_child(egui::UiBuilder::new().scope_id(egui::Id::unique("photocraft-canvas-area")).max_rect(area).layout(*ui.layout()))
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use serde_json::json;

    use super::*;

    /// A selection keeps its ants marching for as long as it is there: each step laid out every
    /// panel again, ten times a second, also behind the browser.
    #[test]
    fn a_step_of_the_ants_repaints_the_panels_and_none_is_asked_for_behind_other_windows() {
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
        app.run("file.new", json!({"width": 600, "height": 400, "background": "white"})).unwrap();
        app.run("select.rect", json!({"x": 100, "y": 100, "width": 200, "height": 150})).unwrap();
        app.ui.notices.clear();
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).with_step_dt(crate::canvas::ANTS_STEP as f32).build_eframe(move |cc| {
            PhotocraftApp::setup_context(&cc.egui_ctx, Default::default());
            app
        });
        let wake = |h: &Harness<'_, PhotocraftApp>| h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay.as_secs_f64();
        let reused = |h: &mut Harness<'_, PhotocraftApp>, steps: u64| {
            let before = h.state().perf_counters.chrome_reused;
            (0..steps).for_each(|_| h.step());
            h.state().perf_counters.chrome_reused - before
        };
        reused(&mut h, 40);
        let n = reused(&mut h, 30);
        assert!(n >= 25, "the panels are laid out for the ants: {n} of 30, {:?}", h.ctx.repaint_causes());
        assert!(wake(&h) <= crate::canvas::ANTS_STEP, "they stopped: {} s", wake(&h));
        // Anything that happens is drawn at once.
        h.hover_at(egui::pos2(20.0, 300.0));
        assert_eq!(reused(&mut h, 3), 0, "the pointer is on the toolbar");
        h.input_mut().focused = false;
        reused(&mut h, 10);
        assert!(wake(&h) > 1.0, "still marching behind another window: {} s", wake(&h));
        h.input_mut().focused = true;
        h.step();
        assert!(wake(&h) <= crate::canvas::ANTS_STEP);
    }
}
