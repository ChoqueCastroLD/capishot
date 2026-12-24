//! The touch interface's pieces over the canvas (the simple interface, and any window a finger
//! has touched: tablets): the touch modifier button, the quick size and opacity sliders, the
//! selection's action bar, the transform's Done and Cancel, the type bar above the keyboard, the
//! color loupe, and what the multi-finger taps do. A desktop driven by a mouse sees none of it.

use egui::{Align2, Color32, CornerRadius, Id, Pos2, Rect, Sense, Stroke, Vec2, pos2, vec2};
use serde_json::json;

use crate::PhotocraftApp;
use crate::theme::Tokens;
use crate::touch_input::{BUTTON_RADIUS, StylusMode, TouchAction};

/// The touch interface applies: the simple interface is on, or a finger has touched the window.
pub fn active(app: &PhotocraftApp) -> bool {
    app.simple || app.touch.touch_seen
}

/// Before the frame: route the fingers (touch_input.rs) with this frame's preferences.
pub fn route(app: &mut PhotocraftApp, ctx: &egui::Context, raw: &mut egui::RawInput) {
    let p = &app.session.prefs().enhanced_controls;
    app.touch.mode = StylusMode::from_pref(p.stylus_input);
    app.touch.gestures = p.touch_gestures;
    // The simple interface shows the button only when asked to (Preferences › Interface): its
    // tools have touch controls of their own for what Shift and Alt do (`touch_locks`).
    let wanted = p.touch_shortcut && (!app.simple || app.session.prefs().interface.simple_modifier_button);
    app.touch.button_enabled = wanted && active(app) && app.session.active().is_some() && !app.ui_hidden && app.ui.text_edit.is_none();
    app.touch.precision = if active(app) { precision(app.ui.tool) } else { crate::touch_input::Precision::Direct };
    let pen_down = app.stylus.feed.get().is_some();
    // The offset cursor is for fingers that land on the canvas itself, not on the bars over it.
    let canvas = app.last_canvas_rect;
    let on_canvas = |p: Pos2| canvas.contains(p) && ctx.layer_id_at(p).is_none_or(|l| l.order == egui::Order::Background) && !covers(ctx, p);
    app.touch.route_with(raw, pen_down, &on_canvas);
    if app.touch.has_carry() {
        ctx.request_repaint();
    } else if app.touch.wants_repaint() {
        ctx.request_repaint_after(std::time::Duration::from_millis(30));
    }
}

/// The tools with an offset cursor (and its loupe) on a touch screen.
pub fn precision(tool: crate::state::Tool) -> crate::touch_input::Precision {
    use crate::state::Tool as T;
    use crate::touch_input::Precision as P;
    match tool {
        T::Lasso | T::CloneStamp | T::Healing | T::SpotHealing | T::Eyedropper => P::Drag,
        T::MagicWand | T::PolygonLasso | T::ColorSampler => P::Aim,
        _ => P::Direct,
    }
}

/// At the start of the frame: what the multi-finger taps asked for.
/// Whether the touch interface is on this frame, for widgets that have no app to ask.
pub fn flagged(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(Id::unique("touch-ui-flag"))).unwrap_or(false)
}

pub fn begin_frame(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let on = active(app);
    // A tool other than a type tool chosen while typing (any way: a bar, the sheet, the palette,
    // automation): the text is kept and the edit ends, so the bars come back.
    if on && app.ui.text_edit.is_some() && !app.ui.tool.is_type() && app.ui.spring.is_none() {
        crate::type_tool::commit(app);
    }
    ctx.data_mut(|d| d.insert_temp(Id::unique("touch-ui-flag"), on));
    // A finger's double tap is slower than a mouse's double click (and a phone's frames slower
    // still): the Polygonal Lasso's double tap to close missed it.
    let delay = if on { 0.5 } else { 0.3 };
    if ctx.options(|o| o.input_options.max_double_click_delay) != delay {
        ctx.options_mut(|o| o.input_options.max_double_click_delay = delay);
    }
    for a in app.touch.take_actions() {
        match a {
            TouchAction::Undo | TouchAction::Redo => {
                // Never while a tool is mid-gesture (the canvas has dropped the stroke by now).
                let id = if a == TouchAction::Undo { "edit.undo" } else { "edit.redo" };
                let enabled = app.session.active().is_some_and(|d| if a == TouchAction::Undo { d.history.can_undo() } else { d.history.can_redo() });
                if enabled && let Err(e) = crate::menus::invoke(app, ctx, id, json!({})) {
                    app.ui.status = e;
                }
            }
            TouchAction::ToggleUi => {
                app.ui_hidden = !app.ui_hidden;
                crate::simple_ui::set_sheet(ctx, crate::simple_ui::Sheet::Closed);
            }
        }
    }
    if app.session.active().is_none() {
        app.ui_hidden = false;
    }
    if app.simple {
        size_brushes_for_document(app, ctx);
    }
}

/// Note where a touch piece drawn elsewhere is (the type bar's buttons), for `ui.inspect`.
pub fn note_rect(ctx: &egui::Context, label: &str, rect: Rect) {
    note(ctx, label, rect);
}

/// Where the control `label` was drawn this frame (the last time), as `ui.inspect` reports it.
pub fn noted_rect(ctx: &egui::Context, label: &str) -> Option<Rect> {
    let rects: Vec<(String, [f32; 4])> = ctx.data(|d| d.get_temp(rects_id())).unwrap_or_default();
    rects.iter().rev().find(|(l, _)| l == label).map(|(_, r)| Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3])))
}

fn note(ctx: &egui::Context, label: &str, rect: Rect) {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<(String, [f32; 4])>>(rects_id()).push((label.to_string(), [rect.min.x, rect.min.y, rect.max.x, rect.max.y]))
    });
}

fn rects_id() -> Id {
    Id::unique("touch-ui-rects")
}

fn prev_rects_id() -> Id {
    Id::unique("touch-ui-rects-prev")
}

/// `ui.inspect`'s `touch`: the router's state and where the touch pieces were drawn.
pub fn inspect(app: &PhotocraftApp, ctx: &egui::Context) -> serde_json::Value {
    // What was noted before the overlays started this frame's list (the options bar), then this
    // frame's: the last one of a label is where it is now.
    let mut rects: Vec<(String, [f32; 4])> = ctx.data(|d| d.get_temp(prev_rects_id())).unwrap_or_default();
    rects.extend(ctx.data(|d| d.get_temp::<Vec<(String, [f32; 4])>>(rects_id())).unwrap_or_default());
    let b = app.touch.button;
    json!({
        "active": active(app),
        "touchSeen": app.touch.touch_seen,
        "penSeen": app.touch.pen_seen,
        "fingersPaint": app.touch.fingers_paint(),
        "uiHidden": app.ui_hidden,
        "button": {"center": b.center.map(|c| [c.x, c.y]), "held": b.held, "alt": b.alt, "moving": b.moving, "enabled": app.touch.button_enabled},
        "modifiers": {"shift": app.touch.held_modifiers().shift, "alt": app.touch.held_modifiers().alt},
        "lastFinger": app.touch.last_start,
        "fingers": app.touch.finger_count(),
        "eguiTouches": ctx.input(|i| i.any_touches()),
        "pointerDown": ctx.input(|i| i.pointer.primary_down()),
        "rects": rects.into_iter().map(|(l, r)| json!({"label": l, "rect": r})).collect::<Vec<_>>(),
    })
}

/// Height the simple interface's floating bars take at the bottom (the button sits above them).
fn bottom_reserve(app: &PhotocraftApp) -> f32 {
    if app.simple { 8.0 + 54.0 + 6.0 + 54.0 } else { 24.0 }
}

fn auto_commit_id() -> Id {
    Id::unique("touch-transform-auto-commit")
}

/// The Free Transform session `session` was opened by a finger on the selected layer's box (a
/// corner, the rotate handle, a pinch inside it): it commits, as one step, once the fingers lift.
pub fn commit_when_lifted(ctx: &egui::Context, session: u64) {
    ctx.data_mut(|d| d.insert_temp(auto_commit_id(), session));
}

/// Commits a finger's quick transform ([`commit_when_lifted`]) once no finger is down and no
/// handle is held.
fn finish_quick_transform(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let Some(session) = ctx.data(|d| d.get_temp::<u64>(auto_commit_id())) else { return };
    if app.ui.transform.as_ref().is_none_or(|t| t.session != session) {
        ctx.data_mut(|d| d.remove::<u64>(auto_commit_id()));
        return;
    }
    let down = ctx.input(|i| i.pointer.any_down() || i.any_touches()) || app.touch.finger_count() > 0;
    if down || crate::transform_tool::gesture_held(app) {
        ctx.request_repaint();
        return;
    }
    ctx.data_mut(|d| d.remove::<u64>(auto_commit_id()));
    crate::transform_tool::commit(app);
}

/// The touch pieces over the canvas, after it and the simple interface's bars.
pub fn overlays(app: &mut PhotocraftApp, ctx: &egui::Context) {
    finish_quick_transform(app, ctx);
    // A finger lifted from the canvas (the tools have seen it by now) ends a one-gesture chip
    // (Duplicate, Set Source).
    let canvas = app.last_canvas_rect;
    let lifted = ctx.input(|i| {
        i.events.iter().find_map(|e| match e {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, .. } if canvas.contains(*pos) => Some(*pos),
            _ => None,
        })
    });
    if lifted.is_some_and(|p| !covers(ctx, p)) {
        crate::touch_locks::gesture_ended(app);
    }
    // Last frame's pieces stay known (`covers`) while this frame draws them again.
    ctx.data_mut(|d| {
        let last = d.remove_temp::<Vec<(String, [f32; 4])>>(rects_id()).unwrap_or_default();
        d.insert_temp(prev_rects_id(), last);
    });
    // Window › Font Projects fills a phone's screen: nothing floats over it.
    if !active(app) || app.session.active().is_none() || app.font_projects.open {
        return;
    }
    if app.ui_hidden {
        show_ui_button(app, ctx);
        return;
    }
    if app.simple {
        status_toast(app, ctx);
    }
    // A tool drawing on the canvas: the selection bar waits (a tap on the bar is no drawing).
    let busy = app.drag.is_some() || app.touch.tool_finger().is_some_and(|p| app.last_canvas_rect.contains(p) && !covers(ctx, p)) && !slider_held(ctx);
    if app.ui.transform.is_some() {
        transform_bar(app, ctx);
    } else if app.ui.text_edit.is_some() {
        type_bar(app, ctx);
        follow_caret(app, ctx);
    } else {
        // The sliders step aside while a stroke paints (they come back when it lifts).
        let painting = busy && !slider_held(ctx);
        if quick_slider_tool(app) && !painting {
            quick_sliders(app, ctx);
        } else {
            ctx.data_mut(|d| d.insert_temp(slider_id(), 0u8));
        }
        if quick_slider_tool(app) {
            size_ring(app, ctx);
        }
        // A Remove tool's waiting mask: Clear mask, the eraser and Run, above the bottom bars.
        if !busy && crate::simple_ui::sheet(ctx) == crate::simple_ui::Sheet::Closed && !app.ui.palette_open && crate::remove_mask_ui::live(app) {
            remove_mask_bar(app, ctx);
        }
        if app.ui.tool == crate::state::Tool::TextSelection {
            if !busy && crate::simple_ui::sheet(ctx) == crate::simple_ui::Sheet::Closed && !app.ui.palette_open {
                crate::text_select_ui::touch_bar(app, ctx);
            }
        } else if !busy && has_selection(app) && crate::simple_ui::sheet(ctx) == crate::simple_ui::Sheet::Closed && !app.ui.palette_open {
            selection_bar(app, ctx);
        } else if !busy && app.ui.tool == crate::state::Tool::Move && crate::simple_ui::sheet(ctx) == crate::simple_ui::Sheet::Closed && !app.ui.palette_open {
            layer_bar(app, ctx);
        } else if !busy && type_layer_selected(app) && crate::simple_ui::sheet(ctx) == crate::simple_ui::Sheet::Closed && !app.ui.palette_open {
            type_layer_bar(app, ctx);
        }
    }
    if app.touch.button_enabled {
        modifier_button(app, ctx);
    }
    // The offset cursor's loupe while a precision tool's finger is down, or a long press's pick.
    let pick = pick_point(app, ctx);
    if let Some(at) = pick.or(app.touch.cursor) {
        loupe(app, ctx, at);
    }
}

fn has_selection(app: &PhotocraftApp) -> bool {
    app.session.active().is_some_and(|d| d.doc.selection.is_some())
}

/// The tools the quick size and opacity sliders are for: those that paint with a brush.
pub fn quick_slider_tool(app: &PhotocraftApp) -> bool {
    app.ui.tool.is_brushlike()
}

/// The canvas's free area: below the top bar and options row, above the floating bars.
pub(crate) fn canvas_area(app: &PhotocraftApp, ctx: &egui::Context) -> Rect {
    let screen = crate::safe_area::rect(ctx);
    let top = if app.simple { 44.0 + if app.ui.panels.options_bar { 44.0 } else { 0.0 } } else { 80.0 };
    Rect::from_min_max(pos2(screen.left(), screen.top() + top), pos2(screen.right(), screen.bottom() - bottom_reserve(app)))
}

/// A touch-sized round button with an icon (or text), drawn at `rect`.
pub(crate) fn round_button(ui: &mut egui::Ui, rect: Rect, icon: Option<&str>, text: &str, selected: bool) -> egui::Response {
    let t = Tokens::get(ui.ctx());
    let resp = ui.allocate_rect(rect, Sense::click());
    let fill = if selected {
        t.accent
    } else if resp.is_pointer_button_down_on() {
        t.hover
    } else {
        t.card
    };
    ui.painter().rect(rect, CornerRadius::same((rect.height() / 2.0) as u8), fill, Stroke::new(1.0, t.card_border), egui::StrokeKind::Inside);
    let fg = if selected { Color32::WHITE } else { t.text };
    match icon {
        Some(i) => crate::icons::paint(ui, rect, i, 20.0, fg),
        None => {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, crate::theme::semibold(13.0), fg);
        }
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    resp
}

/// A type layer is the active layer with a type tool or Move: its action bar shows.
fn type_layer_selected(app: &PhotocraftApp) -> bool {
    use crate::state::Tool;
    matches!(app.ui.tool, Tool::Type | Tool::VerticalType | Tool::BubbleType | Tool::Move)
        && app
            .session
            .active()
            .is_some_and(|d| d.active_layer.and_then(|id| d.doc.layer(id)).is_some_and(|l| matches!(l.content, photocraft_doc::LayerContent::Text(_))))
}

/// The selected layer (the Move tool's, on a phone): what can be done to it, one tap away. Only
/// while a layer is really selected (a tap on an empty spot deselects and the bar goes).
fn layer_bar(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let Some((hidden, locked, text)) = app.session.active().and_then(|st| {
        let id = st.active_layer.filter(|id| st.is_layer_selected(*id))?;
        let l = st.doc.layer(id)?;
        if crate::doc_props_ui::is_background(&st.doc, l) {
            return None;
        }
        Some((!l.visible, l.locks.all, matches!(l.content, photocraft_doc::LayerContent::Text(_))))
    }) else {
        return;
    };
    // Type first (what is done to type most), then what every layer has.
    let mut items: Vec<(&str, &str, &str)> = Vec::new();
    if text {
        items.extend([
            ("type.editText", tl!("Edit text"), "text-cursor"),
            ("type.warpText", tl!("Warp"), "spline"),
            (crate::transform_tool::TYPE_PERSPECTIVE, tl!("Perspective"), "perspective-crop"),
        ]);
    }
    items.extend([
        ("layer.duplicate", tl!("Duplicate"), "copy"),
        ("layer.delete", tl!("Delete"), "trash"),
        ("layer.hideLayers", if hidden { tl!("Show") } else { tl!("Hide") }, if hidden { "eye" } else { "eye-off" }),
        ("layer.lockLayers", if locked { tl!("Unlock") } else { tl!("Lock") }, if locked { "lock-open" } else { "lock" }),
    ]);
    items.extend([
        ("layer.layerStyle.blendingOptions", tl!("Style"), "sparkles"),
        ("layer.arrange.bringForward", tl!("Bring Forward"), "arrow-up"),
        ("layer.arrange.sendBackward", tl!("Send Backward"), "arrow-down"),
        ("edit.freeTransform", tl!("Transform"), "scaling"),
    ]);
    if let Some(id) = action_bar(ctx, canvas_area(app, ctx), "touch-layer-bar", "layer", &items)
        && let Err(e) = crate::menus::invoke(app, ctx, id, json!({}))
        && e != crate::file_dialog::CANCELLED
    {
        app.ui.status = e;
        app.ui.status_error = true;
    }
}

/// A row of actions over the top of the canvas `area`, scrolling sideways when it doesn't fit
/// (with a fade at the edge that has more): each an icon in a circle over its name. Returns the
/// command tapped. Each button is noted as `{key}:{command}`.
pub(crate) fn action_bar<'a>(ctx: &egui::Context, area: Rect, id: &str, key: &str, items: &[(&'a str, &str, &str)]) -> Option<&'a str> {
    let t = Tokens::get(ctx);
    let gap = 2.0;
    let n = items.len() as f32;
    let full = n * SEL_CELL.x + (n - 1.0) * gap + 12.0;
    let width = full.min(area.width() - 16.0);
    let r = Rect::from_min_size(pos2(area.center().x - width / 2.0, area.top() + 8.0), vec2(width, SEL_CELL.y + 12.0));
    let mut run = None;
    crate::overlay_guard::non_modal(ctx, Id::unique(id));
    egui::Area::new(Id::unique(id)).order(egui::Order::Middle).fixed_pos(r.min).show(ctx, |ui| {
        egui::Frame::NONE.fill(t.card).stroke(Stroke::new(1.0, t.card_border)).corner_radius(CornerRadius::same(18)).inner_margin(egui::Margin::same(6)).show(
            ui,
            |ui| {
                ui.set_width(width - 12.0);
                let out = egui::ScrollArea::horizontal()
                    .id_salt((id, "scroll"))
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for &(cmd, name, icon) in items {
                                let (rect, resp) = ui.allocate_exact_size(SEL_CELL, Sense::click());
                                let c = pos2(rect.center().x, rect.top() + 20.0);
                                ui.painter().circle(
                                    c,
                                    19.0,
                                    if resp.is_pointer_button_down_on() { t.hover } else { t.chrome },
                                    Stroke::new(1.0, t.card_border),
                                );
                                crate::icons::paint(ui, Rect::from_center_size(c, Vec2::splat(30.0)), icon, 19.0, t.text);
                                let room = SEL_CELL.x - 2.0;
                                let one = ui.painter().layout_no_wrap(name.to_string(), crate::theme::medium(10.0), t.text_dim).size().x;
                                let size = if one > room { (10.0 * room / one).max(8.0) } else { 10.0 };
                                let mut job = egui::text::LayoutJob::simple(name.to_string(), crate::theme::medium(size), t.text_dim, room);
                                job.wrap.max_rows = 2;
                                job.halign = egui::Align::Center;
                                let g = ui.painter().layout_job(job);
                                ui.painter().galley(pos2(rect.center().x, rect.top() + 42.0), g, t.text_dim);
                                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                                note(ctx, &format!("{key}:{cmd}"), rect);
                                if resp.clicked() {
                                    run = Some(cmd);
                                }
                            }
                        });
                    });
                let view = out.inner_rect;
                let x = out.state.clamped_offset().x;
                let fade = |ui: &egui::Ui, right: bool| {
                    let steps = 12;
                    let w = 28.0;
                    for k in 0..steps {
                        let a = ((k + 1) as f32 / steps as f32 * 230.0) as u8;
                        let xk = if right { view.right() - w + w * k as f32 / steps as f32 } else { view.left() + w - w * (k + 1) as f32 / steps as f32 };
                        let col = Color32::from_rgba_unmultiplied(t.card.r(), t.card.g(), t.card.b(), a);
                        ui.painter().rect_filled(Rect::from_min_max(pos2(xk, view.top()), pos2(xk + w / steps as f32 + 0.5, view.bottom())), 0.0, col);
                    }
                };
                if x + view.width() < out.content_size.x - 1.0 {
                    fade(ui, true);
                }
                if x > 1.0 {
                    fade(ui, false);
                }
            },
        );
    });
    note(ctx, &format!("{key}Bar"), r);
    run
}

/// The selected type layer's action bar: edit its text, warp it (Arc, Arch, Flag…).
fn type_layer_bar(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let t = Tokens::get(ctx);
    let area = canvas_area(app, ctx);
    let actions = [
        ("type.editText", tl!("Edit text"), "text-cursor"),
        ("type.warpText", tl!("Warp"), "spline"),
        (crate::transform_tool::TYPE_PERSPECTIVE, tl!("Perspective"), "perspective-crop"),
    ];
    let w = actions.len() as f32 * (SEL_CELL.x + 2.0) + 12.0;
    let r = Rect::from_min_size(pos2(area.center().x - w / 2.0, area.top() + 8.0), vec2(w, SEL_CELL.y + 12.0));
    let mut run = None;
    crate::overlay_guard::non_modal(ctx, Id::unique("touch-type-layer-bar"));
    egui::Area::new(Id::unique("touch-type-layer-bar")).order(egui::Order::Middle).fixed_pos(r.min).show(ctx, |ui| {
        egui::Frame::NONE.fill(t.card).stroke(Stroke::new(1.0, t.card_border)).corner_radius(CornerRadius::same(18)).inner_margin(egui::Margin::same(6)).show(
            ui,
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for (id, name, icon) in actions {
                        let (rect, resp) = ui.allocate_exact_size(SEL_CELL, Sense::click());
                        let c = pos2(rect.center().x, rect.top() + 20.0);
                        ui.painter().circle(c, 19.0, if resp.is_pointer_button_down_on() { t.hover } else { t.chrome }, Stroke::new(1.0, t.card_border));
                        crate::icons::paint(ui, Rect::from_center_size(c, Vec2::splat(30.0)), icon, 19.0, t.text);
                        ui.painter().text(pos2(rect.center().x, rect.top() + 50.0), Align2::CENTER_CENTER, name, crate::theme::medium(10.0), t.text_dim);
                        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                        note(ctx, &format!("typeLayer:{id}"), rect);
                        if resp.clicked() {
                            run = Some(id);
                        }
                    }
                });
            },
        );
    });
    if let Some(id) = run
        && let Err(e) = crate::menus::invoke(app, ctx, id, serde_json::json!({}))
    {
        app.ui.status = e;
        app.ui.status_error = true;
    }
}

/// The selection's action bar: what a phone does next with a selection, one tap away. Each
/// button has its name (short) under the icon; the full name is its accessible label.
const SELECTION_ACTIONS: [(&str, &str, &str, &str); 10] = [
    ("select.deselect", "Deselect", "Deselect", "x"),
    ("select.inverse", "Invert", "Invert", "contrast"),
    ("edit.fill", "Fill", "Fill", "paint-bucket"),
    ("edit.inpaintAi", "Clean Selected Area with AI", "AI clean", "sparkles"),
    ("select.modify.expand", "Expand", "Expand", "maximize-2"),
    ("select.modify.contract", "Contract", "Contract", "minimize-2"),
    ("edit.copy", "Copy", "Copy", "copy"),
    ("edit.cut", "Cut", "Cut", "scissors"),
    ("edit.freeTransform", "Transform", "Transform", "scaling"),
    ("select.modify.feather", "Feather", "Feather", "circle-dashed"),
];

/// A selection bar button: the icon in a circle over its name (two short lines at most).
const SEL_CELL: Vec2 = vec2(60.0, 66.0);

fn selection_bar(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let t = Tokens::get(ctx);
    let area = canvas_area(app, ctx);
    let gap = 2.0;
    let n = SELECTION_ACTIONS.len() as f32;
    let full = n * SEL_CELL.x + (n - 1.0) * gap + 12.0;
    let width = full.min(area.width() - 16.0);
    let r = Rect::from_min_size(pos2(area.center().x - width / 2.0, area.top() + 8.0), vec2(width, SEL_CELL.y + 12.0));
    let mut run = None;
    crate::overlay_guard::non_modal(ctx, Id::unique("touch-selection-bar"));
    egui::Area::new(Id::unique("touch-selection-bar")).order(egui::Order::Middle).fixed_pos(r.min).show(ctx, |ui| {
        egui::Frame::NONE.fill(t.card).stroke(Stroke::new(1.0, t.card_border)).corner_radius(CornerRadius::same(18)).inner_margin(egui::Margin::same(6)).show(
            ui,
            |ui| {
                ui.set_width(width - 12.0);
                let out = egui::ScrollArea::horizontal()
                    .id_salt("touch-selection-scroll")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for (id, name, short, icon) in SELECTION_ACTIONS {
                                let (rect, resp) = ui.allocate_exact_size(SEL_CELL, Sense::click());
                                let name = crate::i18n::t(name);
                                let p = ui.painter();
                                let c = pos2(rect.center().x, rect.top() + 20.0);
                                p.circle(c, 19.0, if resp.is_pointer_button_down_on() { t.hover } else { t.chrome }, Stroke::new(1.0, t.card_border));
                                crate::icons::paint(ui, Rect::from_center_size(c, Vec2::splat(30.0)), icon, 19.0, t.text);
                                // One line, a little smaller for a long word ("Deseleccionar"), else two.
                                let text = crate::i18n::t(short).to_string();
                                let room = SEL_CELL.x - 2.0;
                                let one = ui.painter().layout_no_wrap(text.clone(), crate::theme::medium(10.0), t.text_dim).size().x;
                                let size = if one > room { (10.0 * room / one).max(8.0) } else { 10.0 };
                                let mut job = egui::text::LayoutJob::simple(text, crate::theme::medium(size), t.text_dim, room);
                                job.wrap.max_rows = 2;
                                job.halign = egui::Align::Center;
                                let g = ui.painter().layout_job(job);
                                ui.painter().galley(pos2(rect.center().x, rect.top() + 42.0), g, t.text_dim);
                                let resp = resp.on_hover_text(name);
                                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
                                note(ctx, &format!("sel:{id}"), rect);
                                if resp.clicked() {
                                    run = Some(id);
                                }
                            }
                        });
                    });
                // More buttons than room: a fade at the edge that has more, so the bar reads as one
                // that scrolls.
                let view = out.inner_rect;
                let x = out.state.clamped_offset().x;
                let more_right = x + view.width() < out.content_size.x - 1.0;
                let more_left = x > 1.0;
                let fade = |ui: &egui::Ui, right: bool| {
                    let steps = 12;
                    let w = 28.0;
                    for k in 0..steps {
                        let a = ((k + 1) as f32 / steps as f32 * 230.0) as u8;
                        let xk = if right { view.right() - w + w * k as f32 / steps as f32 } else { view.left() + w - w * (k + 1) as f32 / steps as f32 };
                        let col = Color32::from_rgba_unmultiplied(t.card.r(), t.card.g(), t.card.b(), a);
                        ui.painter().rect_filled(Rect::from_min_max(pos2(xk, view.top()), pos2(xk + w / steps as f32 + 0.5, view.bottom())), 0.0, col);
                    }
                };
                if more_right {
                    fade(ui, true);
                    note(ctx, "selectionBarMore", Rect::from_min_max(pos2(view.right() - 28.0, view.top()), view.right_bottom()));
                }
                if more_left {
                    fade(ui, false);
                }
            },
        );
    });
    note(ctx, "selectionBar", r);
    if let Some(id) = run
        && let Err(e) = crate::menus::invoke(app, ctx, id, json!({}))
        && e != crate::file_dialog::CANCELLED
    {
        app.ui.status = e;
    }
}

/// The transform's Done and Cancel, big, at the top of the canvas.
/// Paint mask, then run's touch bar (`remove_mask_ui`): Clear mask, the eraser toggle (what ⌥
/// does with a keyboard) and Run, along the bottom of the canvas.
fn remove_mask_bar(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let area = canvas_area(app, ctx);
    let (h, gap, erase_w) = (44.0, 8.0, 56.0);
    let w = ((area.width() - 20.0 - erase_w - 2.0 * gap) / 2.0).min(150.0);
    let x0 = area.center().x - (2.0 * w + erase_w + 2.0 * gap) / 2.0;
    let top = area.bottom() - 8.0 - h;
    let clear = Rect::from_min_size(pos2(x0, top), vec2(w, h));
    let erase = Rect::from_min_size(pos2(clear.right() + gap, top), vec2(erase_w, h));
    let run = Rect::from_min_size(pos2(erase.right() + gap, top), vec2(w, h));
    let mut act = None;
    let erasing = app.remove_mask.erase;
    crate::overlay_guard::non_modal(ctx, Id::unique("touch-remove-mask-bar"));
    egui::Area::new(Id::unique("touch-remove-mask-bar")).order(egui::Order::Foreground).fixed_pos(area.min).show(ctx, |ui| {
        ui.set_min_size(Vec2::ZERO);
        if round_button(ui, clear, None, crate::i18n::t("Clear mask"), false).clicked() {
            act = Some(0);
        }
        if round_button(ui, erase, Some("eraser"), crate::i18n::t("Erase from mask"), erasing).on_hover_text(crate::i18n::t("Erase from mask")).clicked() {
            act = Some(1);
        }
        if round_button(ui, run, None, crate::i18n::t("Run"), true).clicked() {
            act = Some(2);
        }
    });
    note(ctx, "removeMaskClear", clear);
    note(ctx, "removeMaskErase", erase);
    note(ctx, "removeMaskRun", run);
    match act {
        Some(0) => {
            crate::remove_mask_ui::clear(app);
        }
        Some(1) => app.remove_mask.erase = !erasing,
        Some(2) => {
            crate::remove_mask_ui::run(app);
        }
        _ => {}
    }
}

fn transform_bar(app: &mut PhotocraftApp, ctx: &egui::Context) {
    use crate::state::TransformMode as M;
    let area = canvas_area(app, ctx);
    let (w, h) = (104.0, 44.0);
    let cancel = Rect::from_min_size(pos2(area.left() + 10.0, area.top() + 8.0), vec2(w, h));
    let done = Rect::from_min_size(pos2(area.right() - 10.0 - w, area.top() + 8.0), vec2(w, h));
    // Perspective (corners mirror) or Free (Distort: each corner on its own): between Cancel and
    // Done when there is room, else on a row of their own under them (phones). Drawn in the same
    // area as Done and Cancel: an area of their own covered the canvas and took its touches.
    let mode = app.ui.transform.as_ref().filter(|t| t.warp.is_none()).map(|t| t.mode).filter(|m| matches!(m, M::Perspective | M::Distort));
    let modes = mode.map(|_| {
        let between = (done.left() - cancel.right() - 16.0).min(220.0);
        let (room, top) = if between >= 160.0 { (between, cancel.top()) } else { ((area.width() - 20.0).min(240.0), cancel.bottom() + 8.0) };
        let half = room / 2.0;
        let x0 = (cancel.right() + done.left()) / 2.0 - half;
        (Rect::from_min_size(pos2(x0, top), vec2(half - 2.0, h)), Rect::from_min_size(pos2(x0 + half + 2.0, top), vec2(half - 2.0, h)))
    });
    let mut act = None;
    let mut pick = None;
    crate::overlay_guard::non_modal(ctx, Id::unique("touch-transform-bar"));
    egui::Area::new(Id::unique("touch-transform-bar")).order(egui::Order::Foreground).fixed_pos(area.min).show(ctx, |ui| {
        ui.set_min_size(Vec2::ZERO);
        if round_button(ui, cancel, None, crate::i18n::t("Cancel"), false).clicked() {
            act = Some(false);
        }
        if round_button(ui, done, None, crate::i18n::t("Done"), true).clicked() {
            act = Some(true);
        }
        if let (Some((persp, free)), Some(mode)) = (modes, mode) {
            if round_button(ui, persp, None, crate::i18n::t("Perspective"), mode == M::Perspective).clicked() {
                pick = Some(M::Perspective);
            }
            if round_button(ui, free, None, crate::i18n::t("Free"), mode == M::Distort).clicked() {
                pick = Some(M::Distort);
            }
        }
    });
    if let Some((persp, free)) = modes {
        note(ctx, "transformPerspective", persp);
        note(ctx, "transformFree", free);
    }
    if let (Some(m), Some(t)) = (pick, app.ui.transform.as_mut()) {
        t.mode = m;
    }
    note(ctx, "transformCancel", cancel);
    note(ctx, "transformDone", done);
    match act {
        Some(true) => crate::transform_tool::commit(app),
        Some(false) => crate::transform_tool::cancel(app),
        None => {}
    }
}

fn slider_id() -> Id {
    Id::unique("touch-quick-slider")
}

/// A quick slider is being dragged (the brush preview shows, the selection bar waits).
fn slider_held(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<u8>(slider_id())).is_some_and(|k| k > 0)
}

/// Brush size on the quick slider: a cube curve, so small sizes get most of the travel.
const SIZE_MAX: f32 = 1000.0;
pub fn size_to_t(size: f32) -> f32 {
    ((size.clamp(1.0, SIZE_MAX) - 1.0) / (SIZE_MAX - 1.0)).cbrt()
}
pub fn t_to_size(t: f32) -> f32 {
    (1.0 + t.clamp(0.0, 1.0).powi(3) * (SIZE_MAX - 1.0)).round()
}

/// Width of a quick slider.
pub const SLIDER_W: f32 = 30.0;
/// How far past a quick slider's right edge a finger still grabs it (a 44 pt target).
pub const SLIDER_REACH: f32 = 10.0;

/// Where the quick size and opacity sliders go: pinned to the left edge of the canvas `area`, one
/// above the other around its middle, below what floats at the top and above the modifier button
/// (`button_top`) when those show, so nothing floats over them. `above`: what floats at the top
/// (the AI card, the selection bar).
pub fn quick_slider_rects(area: Rect, above: Option<Rect>, button_top: Option<f32>) -> (Rect, Rect) {
    let gap = 12.0;
    let top = above.map_or(area.top() + 8.0, |r| r.bottom().max(area.top()) + 8.0);
    let bottom = button_top.map_or(area.bottom() - 8.0, |b| b.min(area.bottom()) - 8.0);
    let band = (bottom - top).max(0.0);
    let h = ((band - gap) / 2.0).clamp(24.0, 150.0);
    let total = 2.0 * h + gap;
    let mid = (top + bottom) / 2.0;
    let y0 = (mid - total / 2.0).max(top);
    let size = Rect::from_min_size(pos2(area.left() + 4.0, y0), vec2(SLIDER_W, h));
    (size, size.translate(vec2(0.0, h + gap)))
}

/// The quick size and opacity sliders on the left edge (Procreate, ibis Paint): a finger drags
/// either; while it does, its value shows in a bubble beside it and the brush shows at its size
/// in the middle of the canvas.
fn quick_sliders(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let t = Tokens::get(ctx);
    let area = canvas_area(app, ctx);
    let button_top = app.touch.button_enabled.then_some(()).and(app.touch.button.center).map(|c| c.y - BUTTON_RADIUS - 4.0);
    // The selection bar floats at the top of the canvas when there is a selection.
    let mut above = crate::ai_progress::card_rect(ctx);
    if has_selection(app) && crate::simple_ui::sheet(ctx) == crate::simple_ui::Sheet::Closed && !app.ui.palette_open {
        let bar = Rect::from_min_size(area.min, vec2(area.width(), 8.0 + SEL_CELL.y + 12.0));
        above = Some(above.map_or(bar, |r| r.union(bar)));
    }
    let (size_r, opac_r) = quick_slider_rects(area, above, button_top);
    crate::paint_mouse::sync_tool_brush(app);
    let before = app.session.tools.brush.clone();
    let mut b = before.clone();
    let mut held = 0u8;
    let mut bubble = None;
    crate::overlay_guard::non_modal(ctx, Id::unique("touch-quick-sliders"));
    egui::Area::new(Id::unique("touch-quick-sliders")).order(egui::Order::Middle).fixed_pos(size_r.min).show(ctx, |ui| {
        for (k, rect) in [(1u8, size_r), (2u8, opac_r)] {
            // Slim to see, a finger wide to grab: the touch area reaches past its right edge.
            let hit = Rect::from_min_max(pos2(rect.left() - 4.0, rect.top()), pos2(rect.right() + SLIDER_REACH, rect.bottom()));
            let resp = ui.allocate_rect(hit, Sense::click_and_drag());
            let v = if k == 1 { size_to_t(b.size) } else { b.opacity.clamp(0.0, 1.0) };
            let p = ui.painter();
            let r = CornerRadius::same((SLIDER_W / 2.0) as u8);
            p.rect(rect, r, t.card.gamma_multiply(0.92), Stroke::new(1.0, t.card_border), egui::StrokeKind::Inside);
            let fill_h = (rect.height() - 6.0) * v;
            let fill = Rect::from_min_max(pos2(rect.left() + 3.0, rect.bottom() - 3.0 - fill_h), pos2(rect.right() - 3.0, rect.bottom() - 3.0));
            p.rect_filled(fill, CornerRadius::same((SLIDER_W / 2.0 - 3.0) as u8), t.accent_soft);
            let knob = pos2(rect.center().x, (rect.bottom() - 3.0 - fill_h).clamp(rect.top() + 9.0, rect.bottom() - 9.0));
            p.circle(knob, 7.0, t.accent, Stroke::new(2.0, Color32::WHITE));
            let name = if k == 1 { tl!("Brush size slider") } else { tl!("Brush opacity slider") };
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, name));
            note(ctx, if k == 1 { "sizeSlider" } else { "opacitySlider" }, hit);
            if (resp.dragged() || resp.is_pointer_button_down_on())
                && let Some(pos) = resp.interact_pointer_pos()
            {
                let tv = ((rect.bottom() - 3.0 - pos.y) / (rect.height() - 6.0)).clamp(0.0, 1.0);
                if k == 1 {
                    b.size = t_to_size(tv).min(photocraft_engine::paint::MAX_BRUSH_SIZE);
                } else {
                    b.opacity = (tv * 100.0).round().max(1.0) / 100.0;
                }
                held = k;
                let label = if k == 1 { format!("{} px", b.size.round() as i64) } else { format!("{}%", (b.opacity * 100.0).round() as i64) };
                bubble = Some((rect, knob.y, label));
            }
        }
    });
    ctx.data_mut(|d| d.insert_temp(slider_id(), held));
    // The value only while a finger drags the slider: in a bubble beside it, at the knob.
    if let Some((rect, y, label)) = bubble {
        let font = crate::theme::semibold(13.0);
        let g = ctx.fonts_mut(|f| f.layout_no_wrap(label, font, t.text));
        let size = g.size() + vec2(16.0, 10.0);
        let screen = crate::safe_area::rect(ctx);
        let y = y.clamp(area.top() + size.y / 2.0, area.bottom() - size.y / 2.0);
        let br = Rect::from_min_size(pos2(rect.right() + 8.0, y - size.y / 2.0), size);
        let br = br.translate(vec2((screen.right() - 4.0 - br.right()).min(0.0), 0.0));
        egui::Area::new(Id::unique("touch-slider-bubble")).order(egui::Order::Foreground).interactable(false).fixed_pos(br.min).show(ctx, |ui| {
            ui.allocate_exact_size(size, Sense::hover());
            ui.painter().rect(br, CornerRadius::same(10), t.card, Stroke::new(1.0, t.card_border), egui::StrokeKind::Inside);
            ui.painter().galley(br.min + vec2(8.0, 5.0), g, t.text);
        });
        note(ctx, "sliderBubble", br);
    }
    if held > 0 {
        brush_preview(app, ctx, &b, area);
    }
    crate::brush_panel::commit_gesture(app, ctx, &before, &b);
}

/// When a finger lands with a painting tool: a ring of the brush's size around it, fading out
/// over a moment, so the size is seen where it paints.
fn size_ring(app: &PhotocraftApp, ctx: &egui::Context) {
    let id = Id::unique("touch-size-ring");
    let now = ctx.input(|i| i.time);
    let finger = app.touch.tool_finger().filter(|p| app.last_canvas_rect.contains(*p) && !covers(ctx, *p) && app.drag.is_some());
    let Some(at) = finger else {
        ctx.data_mut(|d| d.remove::<f64>(id));
        return;
    };
    let since = match ctx.data(|d| d.get_temp::<f64>(id)) {
        Some(s) => s,
        None => {
            ctx.data_mut(|d| d.insert_temp(id, now));
            now
        }
    };
    let age = (now - since) as f32;
    const SHOW: f32 = 0.9;
    if age > SHOW {
        return;
    }
    let fade = (1.0 - age / SHOW).clamp(0.0, 1.0);
    let r = (app.session.tools.brush.size * app.point_zoom() / 2.0).clamp(3.0, 400.0);
    egui::Area::new(Id::unique("touch-size-ring-area")).order(egui::Order::Foreground).interactable(false).fixed_pos(at - Vec2::splat(r + 4.0)).show(
        ctx,
        |ui| {
            ui.allocate_exact_size(Vec2::splat(2.0 * r + 8.0), Sense::hover());
            let p = ui.painter();
            p.circle_stroke(at, r + 0.5, Stroke::new(2.5, Color32::from_black_alpha((160.0 * fade) as u8)));
            p.circle_stroke(at, r, Stroke::new(1.5, Color32::from_white_alpha((235.0 * fade) as u8)));
        },
    );
    ctx.request_repaint();
}

/// A phone's starting brush size: about a 25th of the page's side in view (whole pixels, 3 px at
/// least), so the first stroke is neither a hair nor a blob whatever the page's resolution.
pub fn phone_brush_size(canvas: Rect, point_zoom: f32, doc_size: [u32; 2]) -> f32 {
    let zoom = if point_zoom.is_finite() && point_zoom > 0.0 { point_zoom } else { 1.0 };
    let seen = (canvas.width().min(canvas.height()) / zoom).min(doc_size[0].min(doc_size[1]) as f32);
    (seen / 25.0).round().clamp(3.0, 500.0)
}

/// The phone's brushes start at [`phone_brush_size`] for each document opened, unless the size was
/// changed by hand (it is then the user's).
fn size_brushes_for_document(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let id = Id::unique("touch-phone-brush-size");
    let Some(st) = app.session.active() else { return };
    let doc = st.doc.id;
    let doc_size = [st.doc.size.width, st.doc.size.height];
    let last: Option<(photocraft_doc::DocId, f32)> = ctx.data(|d| d.get_temp(id));
    if last.is_some_and(|(d, _)| d == doc) || app.last_canvas_rect.width() < 1.0 {
        return;
    }
    // Once the view has settled on the new page (laid out and fitted for a few frames).
    let seen = Id::unique("touch-phone-brush-seen");
    let frames = ctx.data(|d| d.get_temp::<(photocraft_doc::DocId, u32)>(seen)).filter(|(d, _)| *d == doc).map_or(0, |(_, n)| n) + 1;
    ctx.data_mut(|d| d.insert_temp(seen, (doc, frames)));
    let fitting = app.session.active_index().and_then(|i| app.ui.views.get(i)).is_none_or(|v| v.fit_pending || v.fill_pending);
    if frames < 3 || fitting {
        ctx.request_repaint();
        return;
    }
    let factory = photocraft_engine::paint::BrushSettings::default().size;
    let untouched = |s: f32| s == factory || last.is_some_and(|(_, auto)| s == auto);
    let auto = phone_brush_size(app.last_canvas_rect, app.point_zoom(), doc_size);
    if untouched(app.session.tools.brush.size) {
        app.session.tools.brush.size = auto;
        app.session.tools.brush_changed();
    }
    for (_, b) in &mut app.ui.tool_brushes {
        if untouched(b.size) {
            b.size = auto;
        }
    }
    ctx.data_mut(|d| d.insert_temp(id, (doc, auto)));
}

/// The brush at its size on screen (and its opacity) in the middle of the canvas, while a quick
/// slider moves.
fn brush_preview(app: &PhotocraftApp, ctx: &egui::Context, b: &photocraft_engine::paint::BrushSettings, area: Rect) {
    let t = Tokens::get(ctx);
    let zoom = app.point_zoom().max(0.001);
    let r = (b.size * zoom / 2.0).clamp(1.0, area.width().min(area.height()) * 0.45);
    let c = area.center();
    egui::Area::new(Id::unique("touch-brush-preview")).order(egui::Order::Foreground).interactable(false).fixed_pos(area.min).show(ctx, |ui| {
        ui.allocate_exact_size(Vec2::ZERO, Sense::hover());
        let p = ui.painter();
        let fg = app.session.tools.foreground;
        let col =
            Color32::from_rgba_unmultiplied((fg[0] * 255.0) as u8, (fg[1] * 255.0) as u8, (fg[2] * 255.0) as u8, (b.opacity.clamp(0.0, 1.0) * 255.0) as u8);
        // The brush's colour inside a dark and a light ring: visible over any image.
        p.circle_filled(c, r, col);
        p.circle_stroke(c, r + 1.0, Stroke::new(1.5, Color32::from_black_alpha(200)));
        p.circle_stroke(c, r + 2.5, Stroke::new(1.5, Color32::from_white_alpha(220)));
        let _ = t;
    });
    note(ctx, "brushPreview", Rect::from_center_size(c, Vec2::splat(2.0 * r)));
}

/// While the interface is hidden: a small button in the corner brings it back (as four fingers do).
fn show_ui_button(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let t = Tokens::get(ctx);
    let screen = ctx.content_rect();
    let r = Rect::from_min_size(pos2(screen.right() - 52.0, screen.top() + 8.0), Vec2::splat(44.0));
    crate::overlay_guard::non_modal(ctx, Id::unique("touch-show-ui"));
    egui::Area::new(Id::unique("touch-show-ui")).order(egui::Order::Foreground).fixed_pos(r.min).show(ctx, |ui| {
        let (rect, resp) = ui.allocate_exact_size(r.size(), Sense::click());
        ui.painter().circle_filled(rect.center(), 20.0, Color32::from_black_alpha(110));
        crate::icons::paint(ui, rect, "maximize-2", 18.0, t.text);
        let label = tl!("Show the interface");
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        note(ctx, "showUi", rect);
        if resp.clicked() {
            app.ui_hidden = false;
        }
    });
}

/// The touch modifier button: a circle bottom left. The router (touch_input.rs) reads the finger
/// on it; this draws it: the inner ring is Shift, the outer Alt, and a press held alone lifts it
/// to be moved.
fn modifier_button(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let t = Tokens::get(ctx);
    let screen = ctx.content_rect();
    let default = crate::touch_input::default_button_center(screen, bottom_reserve(app));
    app.touch.place_button(screen, default);
    let b = app.touch.button;
    let Some(c) = b.center else { return };
    let outer = crate::touch_input::ALT_RADIUS;
    let size = Vec2::splat(2.0 * outer + 8.0);
    egui::Area::new(Id::unique("touch-modifier")).order(egui::Order::Foreground).interactable(false).fixed_pos(c - size / 2.0).show(ctx, |ui| {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let p = ui.painter();
        let center = rect.center();
        if b.held && !b.moving {
            // The rings while held: Shift inside, Alt outside, the active one lit.
            p.circle(center, outer, if b.alt { t.accent } else { Color32::from_black_alpha(170) }, Stroke::new(1.5, Color32::from_white_alpha(120)));
            p.text(center + vec2(0.0, -outer + 11.0), Align2::CENTER_CENTER, "⌥ Alt", crate::theme::semibold(11.0), Color32::WHITE);
        }
        let lifted = b.moving;
        let fill = if b.held && !b.alt && !lifted { t.accent } else { t.card };
        p.add(egui::epaint::CircleShape {
            center: center + vec2(0.0, if lifted { 6.0 } else { 3.0 }),
            radius: BUTTON_RADIUS,
            fill: Color32::from_black_alpha(if lifted { 110 } else { 70 }),
            stroke: Stroke::NONE,
        });
        p.circle(center, BUTTON_RADIUS, fill, Stroke::new(2.0, if b.held { t.accent } else { t.card_border }));
        let text = if b.held && !b.alt && !lifted { Color32::WHITE } else { t.text };
        p.text(center, Align2::CENTER_CENTER, if lifted { "✥" } else { "⇧" }, crate::theme::semibold(20.0), text);
        note(ctx, "modifier", Rect::from_center_size(center, Vec2::splat(2.0 * BUTTON_RADIUS)));
    });
}

/// Whether `p` (screen points) is on a touch piece, so the canvas leaves it alone.
pub fn covers(ctx: &egui::Context, p: Pos2) -> bool {
    let mut rects: Vec<(String, [f32; 4])> = ctx.data(|d| d.get_temp(prev_rects_id())).unwrap_or_default();
    rects.extend(ctx.data(|d| d.get_temp::<Vec<(String, [f32; 4])>>(rects_id())).unwrap_or_default());
    rects.iter().any(|(_, r)| Rect::from_min_max(pos2(r[0], r[1]), pos2(r[2], r[3])).contains(p))
}

/// Pixels across the loupe (an odd count: the middle one is the sampled pixel).
const LOUPE_PX: i32 = 15;
/// The loupe's diameter (points).
const LOUPE: f32 = 120.0;

fn loupe_cache_id() -> Id {
    Id::unique("touch-loupe-cache")
}

/// The pixels around document pixel (`x`, `y`) of the active document's composite, row by row,
/// for the loupe (cached for the revision and pixel, so a still finger renders nothing).
fn loupe_pixels(app: &PhotocraftApp, ctx: &egui::Context, x: i32, y: i32) -> Option<Vec<Color32>> {
    let st = app.session.active()?;
    let key = (st.doc.id.0, st.revision, x, y);
    if let Some((k, px)) = ctx.data(|d| d.get_temp::<((u64, u64, i32, i32), std::sync::Arc<Vec<Color32>>)>(loupe_cache_id()))
        && k == key
    {
        return Some(px.as_ref().clone());
    }
    let half = LOUPE_PX / 2;
    let rect = photocraft_geom::Rect { x0: x - half, y0: y - half, x1: x + half + 1, y1: y + half + 1 };
    let buf = photocraft_compose::render(&st.doc, rect);
    let n = (LOUPE_PX * LOUPE_PX) as usize;
    let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let px: Vec<Color32> = (0..n)
        .map(|i| {
            let p = buf.px.get(i).copied().unwrap_or([0.0; 4]);
            // Over a checkerboard grey, like the canvas's transparency.
            let a = p[3].clamp(0.0, 1.0);
            let bg = 0.8;
            Color32::from_rgb(to8(p[0] * a + bg * (1.0 - a)), to8(p[1] * a + bg * (1.0 - a)), to8(p[2] * a + bg * (1.0 - a)))
        })
        .collect();
    ctx.data_mut(|d| d.insert_temp(loupe_cache_id(), (key, std::sync::Arc::new(px.clone()))));
    Some(px)
}

/// The magnifier over the point a finger aims at (`at`, screen points): the pixels around it
/// enlarged, the middle one framed, and a ring in the colour under it. Shown above the point (below
/// when there is no room) so neither the finger nor the loupe hides it.
pub fn loupe(app: &PhotocraftApp, ctx: &egui::Context, at: Pos2) {
    let Some(d) = crate::canvas::doc_point_at(app, at) else { return };
    let (x, y) = (d[0].floor() as i32, d[1].floor() as i32);
    let Some(px) = loupe_pixels(app, ctx, x, y) else { return };
    let t = Tokens::get(ctx);
    let screen = crate::safe_area::rect(ctx);
    let above = at.y - 70.0 - LOUPE / 2.0;
    let cy = if above - LOUPE / 2.0 > screen.top() + 8.0 { above } else { at.y + 70.0 + LOUPE / 2.0 };
    let center = pos2(at.x.clamp(screen.left() + LOUPE / 2.0 + 4.0, screen.right() - LOUPE / 2.0 - 4.0), cy);
    let mid = px[(LOUPE_PX * LOUPE_PX / 2) as usize];
    egui::Area::new(Id::unique("touch-loupe")).order(egui::Order::Tooltip).interactable(false).fixed_pos(center - Vec2::splat(LOUPE / 2.0 + 6.0)).show(
        ctx,
        |ui| {
            ui.allocate_exact_size(Vec2::splat(LOUPE + 12.0), Sense::hover());
            let p = ui.painter();
            let cell = LOUPE / LOUPE_PX as f32;
            let origin = center - Vec2::splat(LOUPE / 2.0);
            // The pixel grid, clipped to the circle by painting cells whose centre is inside it.
            for row in 0..LOUPE_PX {
                for col in 0..LOUPE_PX {
                    let c = origin + vec2(col as f32 * cell, row as f32 * cell);
                    if (c + Vec2::splat(cell / 2.0) - center).length() > LOUPE / 2.0 - 2.0 {
                        continue;
                    }
                    p.rect_filled(Rect::from_min_size(c, Vec2::splat(cell + 0.5)), 0.0, px[(row * LOUPE_PX + col) as usize]);
                }
            }
            p.circle_stroke(center, LOUPE / 2.0 + 3.0, Stroke::new(6.0, mid));
            p.circle_stroke(center, LOUPE / 2.0 + 6.0, Stroke::new(1.5, t.card_border));
            p.circle_stroke(center, LOUPE / 2.0, Stroke::new(1.5, Color32::from_black_alpha(140)));
            let m = Rect::from_center_size(center, Vec2::splat(cell));
            p.rect_stroke(m, 0.0, Stroke::new(1.5, Color32::WHITE), egui::StrokeKind::Outside);
            p.rect_stroke(m.expand(1.5), 0.0, Stroke::new(1.0, Color32::BLACK), egui::StrokeKind::Outside);
        },
    );
    note(ctx, "loupe", Rect::from_center_size(center, Vec2::splat(LOUPE)));
    // The cursor itself: a crosshair where the tool acts.
    egui::Area::new(Id::unique("touch-cursor")).order(egui::Order::Tooltip).interactable(false).fixed_pos(at - Vec2::splat(14.0)).show(ctx, |ui| {
        ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
        let p = ui.painter();
        for (w, c) in [(3.0, Color32::BLACK), (1.5, Color32::WHITE)] {
            p.line_segment([at - vec2(12.0, 0.0), at - vec2(4.0, 0.0)], Stroke::new(w, c));
            p.line_segment([at + vec2(4.0, 0.0), at + vec2(12.0, 0.0)], Stroke::new(w, c));
            p.line_segment([at - vec2(0.0, 12.0), at - vec2(0.0, 4.0)], Stroke::new(w, c));
            p.line_segment([at + vec2(0.0, 4.0), at + vec2(0.0, 12.0)], Stroke::new(w, c));
        }
    });
}

fn pick_id() -> Id {
    Id::unique("touch-long-press-pick")
}

/// A long press on the canvas with a painting tool picks a color (or the Clone Stamp's source)
/// while the finger stays down: the canvas calls this when the press fires.
pub fn start_pick(app: &mut PhotocraftApp, ctx: &egui::Context) {
    app.touch.take_over();
    ctx.data_mut(|d| d.insert_temp(pick_id(), true));
    ctx.request_repaint();
}

pub fn picking(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(pick_id())).unwrap_or(false)
}

/// The long press's pick point, while it lasts; it samples as the finger moves and ends when it lifts.
fn pick_point(app: &mut PhotocraftApp, ctx: &egui::Context) -> Option<Pos2> {
    if !picking(ctx) {
        return None;
    }
    let Some(finger) = app.touch.tool_finger() else {
        ctx.data_mut(|d| d.remove::<bool>(pick_id()));
        return None;
    };
    // With the offset cursor (the Clone Stamp, the healing brushes), where it points.
    let at = app.touch.cursor.unwrap_or(finger);
    if let Some(d) = crate::canvas::doc_point_at(app, at) {
        if app.ui.tool == crate::state::Tool::CloneStamp || app.ui.tool == crate::state::Tool::Healing {
            crate::retouch_ui::set_source(app, d[0], d[1]);
        } else {
            crate::canvas::sample_eyedropper(app, d[0], d[1], egui::Modifiers::NONE);
        }
    }
    ctx.request_repaint();
    Some(at)
}

/// Two fingers whose pinch began inside the Free Transform box: their pinch scales, their twist
/// turns and their pan moves the box's contents (Photoshop on the iPad). A pinch begun outside
/// navigates. Returns whether this frame's fingers are the box's.
pub fn transform_pinch(app: &mut PhotocraftApp, ctx: &egui::Context, xf: &crate::canvas::ViewXform) -> bool {
    let id = Id::unique("touch-box-pinch");
    let m = ctx.input(|i| i.multi_touch()).filter(|m| m.num_touches >= 2);
    // A phone, the Move tool, no box open: two fingers that land on the selected layer's box
    // scale and turn the layer (a quick transform, committed when they lift); elsewhere they
    // navigate, as in Photoshop on the iPad.
    if let Some(m) = m
        && app.simple
        && app.ui.transform.is_none()
        && app.ui.tool == crate::state::Tool::Move
        && ctx.data(|d| d.get_temp::<bool>(id)).is_none()
        && crate::canvas::transform_controls_rect_pub(app, xf).is_some_and(|r| r.contains(m.center_pos) || r.contains(m.start_pos))
    {
        match crate::transform_tool::begin(app, ctx) {
            Ok(()) => {
                if let Some(t) = app.ui.transform.as_ref() {
                    commit_when_lifted(ctx, t.session);
                }
            }
            Err(e) => app.ui.status = e,
        }
    }
    let Some(m) = m.filter(|_| active(app) && app.ui.transform.as_ref().is_some_and(|t| t.warp.is_none())) else {
        ctx.data_mut(|d| d.remove::<bool>(id));
        return false;
    };
    let inside = match ctx.data(|d| d.get_temp::<bool>(id)) {
        Some(v) => v,
        None => {
            let quad = app.ui.transform.as_ref().map(|t| t.quad).unwrap_or_default();
            let pts: Vec<Pos2> = quad.iter().map(|q| xf.to_screen(q[0] as f32, q[1] as f32)).collect();
            // The fingers' centre when the pinch is first seen (egui's `start_pos` is the
            // first finger's place, which a small box doesn't contain).
            let v = point_in_polygon(&pts, m.center_pos) || point_in_polygon(&pts, m.start_pos);
            ctx.data_mut(|d| d.insert_temp(id, v));
            v
        }
    };
    if !inside {
        return false;
    }
    let prev = m.center_pos - m.translation_delta;
    let (c, p0) = (xf.to_doc(m.center_pos), xf.to_doc(prev));
    let move_by = [c[0] - p0[0], c[1] - p0[1]];
    let s = f64::from(m.zoom_delta).clamp(0.5, 2.0);
    let a = f64::from(m.rotation_delta) * if xf.flip { -1.0 } else { 1.0 };
    let (sin, cos) = a.sin_cos();
    let map = |q: [f64; 2]| {
        let (x, y) = (q[0] + move_by[0] - c[0], q[1] + move_by[1] - c[1]);
        [c[0] + s * (cos * x - sin * y), c[1] + s * (sin * x + cos * y)]
    };
    if let Some(t) = app.ui.transform.as_mut()
        && s.is_finite()
        && a.is_finite()
        && move_by.iter().all(|v| v.is_finite())
    {
        for q in &mut t.quad {
            *q = map(*q);
        }
        t.pivot = map(t.pivot);
    }
    ctx.request_repaint();
    true
}

fn point_in_polygon(pts: &[Pos2], p: Pos2) -> bool {
    let mut c = false;
    let n = pts.len();
    for i in 0..n {
        let (a, b) = (pts[i], pts[(i + n - 1) % n]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            c = !c;
        }
    }
    c
}

/// Degrees within which a two-finger twist let go snaps the view upright.
pub const SNAP_DEG: f32 = 6.0;

/// When two fingers lift after turning the view, a turn within [`SNAP_DEG`] of upright snaps to 0.
pub fn snap_rotation(ctx: &egui::Context, rotation: &mut f32) {
    let id = Id::unique("touch-turn-active");
    let multi = ctx.input(|i| i.multi_touch().is_some_and(|m| m.num_touches >= 2));
    let was = ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    if multi != was {
        ctx.data_mut(|d| d.insert_temp(id, multi));
    }
    if was && !multi {
        let d = rotation.rem_euclid(360.0);
        if d != 0.0 && (d <= SNAP_DEG || d >= 360.0 - SNAP_DEG) {
            *rotation = 0.0;
        }
    }
}

/// While text is edited: the type bar at the bottom of the visible window, which the keyboard
/// shrinks (`interactive-widget=resizes-content`, and the web shell fits the page to the visual
/// viewport on iOS), so it sits right above the keyboard.
/// The height of the phone's type bar: one row when everything fits, else two
/// (`type_tool::touch_bar_rows`).
pub fn type_bar_height(ctx: &egui::Context) -> f32 {
    let screen = crate::safe_area::rect(ctx);
    let rows = crate::type_tool::touch_bar_rows(ctx, screen.width() - 12.0 - 16.0) as f32;
    12.0 + rows * crate::type_tool::TOUCH_BAR_ROW + (rows - 1.0) * 6.0
}

fn type_bar(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let t = Tokens::get(ctx);
    let screen = crate::safe_area::rect(ctx);
    let h = type_bar_height(ctx);
    let r = Rect::from_min_size(pos2(screen.left() + 6.0, screen.bottom() - h - 6.0), vec2(screen.width() - 12.0, h));
    crate::overlay_guard::non_modal(ctx, Id::unique("touch-type-bar"));
    egui::Area::new(Id::unique("touch-type-bar")).order(egui::Order::Foreground).fixed_pos(r.min).show(ctx, |ui| {
        egui::Frame::NONE
            .fill(t.card)
            .stroke(Stroke::new(1.0, t.card_border))
            .corner_radius(CornerRadius::same(18))
            .inner_margin(egui::Margin::symmetric(8, 6))
            .show(ui, |ui| {
                ui.set_width(r.width() - 16.0);
                crate::type_tool::touch_bar(app, ui);
            });
    });
    note(ctx, "typeBar", r);
}

/// What the caret follow last did: the edit it followed (layer, caret, document revision), the
/// view it left (zoom, centre), and whether a hand gesture has paused it.
#[derive(Clone, Copy, Default)]
struct Follow {
    edit: (u64, usize, u64),
    left: Option<(f32, [f32; 2])>,
    paused: bool,
}

/// The smallest caret height (points) the follow keeps readable: smaller text is zoomed in to
/// [`CARET_READABLE`].
const CARET_SMALL: f32 = 10.0;
const CARET_READABLE: f32 = 20.0;

/// Where the view should move so the caret `caret` (screen) sits inside `safe`: the smallest pan
/// that brings it in (screen points), and the zoom factor that makes a too-small caret readable.
pub fn caret_follow_step(caret: Rect, safe: Rect) -> (Vec2, f32) {
    let zoom = if caret.height() > 0.5 && caret.height() < CARET_SMALL { CARET_READABLE / caret.height() } else { 1.0 };
    let c = caret.center();
    let half = vec2(4.0, caret.height() / 2.0 + 4.0);
    let inner = Rect::from_min_max(safe.min + half, (safe.max - half).max(safe.min + half));
    let target = pos2(c.x.clamp(inner.left(), inner.right()), c.y.clamp(inner.top(), inner.bottom()));
    (target - c, zoom)
}

/// While text is typed on a phone, the view follows the caret: it pans (and zooms in on tiny
/// text) so the caret stays in view above the type bar and the keyboard, gliding there over a
/// few frames. A hand gesture on the view stops the follow until the next edit.
fn follow_caret(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let id = Id::unique("touch-follow-caret");
    let Some(ed) = app.ui.text_edit.as_ref() else { return };
    let (layer, caret_at) = (ed.layer, ed.caret);
    let Some(i) = app.session.active_index() else { return };
    let revision = app.session.active().map_or(0, |s| s.revision);
    let mut f: Follow = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    let Some(v) = app.ui.views.get(i) else { return };
    let now_view = (v.zoom, v.center);
    let edit = (layer, caret_at, revision);
    if f.edit != edit {
        // An edit (typing, a caret move): follow again.
        f = Follow { edit, left: f.left, paused: false };
    } else if f.left.is_some_and(|(z, c)| (z - now_view.0).abs() > 1e-4 || (c[0] - now_view.1[0]).abs() > 0.01 || (c[1] - now_view.1[1]).abs() > 0.01) {
        // The view moved without us: a pinch or a pan. Leave it there.
        f.paused = true;
    }
    let fingers_on_view = ctx.input(|i| i.multi_touch().is_some());
    if f.paused || fingers_on_view {
        f.left = Some(now_view);
        ctx.data_mut(|d| d.insert_temp(id, f));
        return;
    }
    let Some(caret) = crate::type_tool::caret_screen_rect(app) else {
        ctx.data_mut(|d| d.insert_temp(id, f));
        return;
    };
    let canvas = app.last_canvas_rect;
    let screen = crate::safe_area::rect(ctx);
    let bar_top = screen.bottom() - type_bar_height(ctx) - 12.0;
    let safe = Rect::from_min_max(pos2(canvas.left() + 16.0, canvas.top() + 16.0), pos2(canvas.right() - 16.0, bar_top.min(canvas.bottom()) - 16.0));
    let (pan, zoom) = caret_follow_step(caret, safe);
    let Some(xf) = crate::canvas::ViewXform::active(app) else { return };
    let ppp = app.canvas_ppp();
    let Some(v) = app.ui.views.get_mut(i) else { return };
    // A fraction of the way each frame: the view glides instead of jumping.
    const K: f32 = 0.3;
    let mut moved = false;
    if (zoom - 1.0).abs() > 0.01 {
        let doc = xf.to_doc(caret.center());
        let nz = (v.zoom * (1.0 + (zoom - 1.0) * K)).min(32.0);
        if nz > v.zoom {
            let r = v.zoom / nz;
            v.center = [doc[0] as f32 + (v.center[0] - doc[0] as f32) * r, doc[1] as f32 + (v.center[1] - doc[1] as f32) * r];
            v.zoom = nz;
            moved = true;
        }
    }
    if pan.length() > 0.5 {
        let step = if pan.length() * K < 1.0 { pan } else { pan * K };
        let d = xf.unmap_vec(step) / (v.zoom / ppp);
        v.center[0] -= d.x;
        v.center[1] -= d.y;
        moved = true;
    }
    if moved {
        v.zoom_animating = false;
        v.zoom_anchor = None;
        ctx.request_repaint();
    }
    f.left = Some((v.zoom, v.center));
    ctx.data_mut(|d| d.insert_temp(id, f));
}

#[cfg(test)]
#[path = "touch_ui_tests.rs"]
mod tests;

/// Seconds a status message stays up as a toast.
const TOAST_S: f64 = 3.0;

/// The simple interface has no status bar: a new status message (an error, a hint such as the
/// Clone Stamp's "Alt-click to define a source point") shows for a few seconds as a pill at the
/// top of the canvas, so nothing fails silently.
fn status_toast(app: &PhotocraftApp, ctx: &egui::Context) {
    let id = Id::unique("touch-status-toast");
    let now = ctx.input(|i| i.time);
    let text = app.ui.status.trim().to_string();
    let (last, since): (String, f64) = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    let since = if text != last {
        ctx.data_mut(|d| d.insert_temp(id, (text.clone(), now)));
        now
    } else {
        since
    };
    // A notice already says it (top of the window).
    if text.is_empty() || now - since > TOAST_S || !app.ui.notices.is_empty() {
        return;
    }
    let t = Tokens::get(ctx);
    let area = canvas_area(app, ctx);
    let font = crate::theme::medium(13.0);
    // Clear of the quick sliders on the left (and as far from the right edge), below where the
    // selection bar and the AI card float.
    let side = 4.0 + SLIDER_W + SLIDER_REACH + 8.0;
    let max_w = (area.width() - 2.0 * side - 28.0).max(80.0);
    let galley = ctx.fonts_mut(|f| f.layout(text.clone(), font, if app.ui.status_error { t.warning } else { t.text }, max_w));
    let size = galley.size() + vec2(28.0, 16.0);
    let below = (area.top() + 8.0 + SEL_CELL.y + 12.0 + 8.0).max(crate::ai_progress::card_rect(ctx).map_or(0.0, |r| r.bottom() + 8.0));
    let pos = pos2(area.center().x - size.x / 2.0, below);
    egui::Area::new(id).order(egui::Order::Foreground).interactable(false).fixed_pos(pos).show(ctx, |ui| {
        let (r, _) = ui.allocate_exact_size(size, Sense::hover());
        ui.painter().rect(
            r,
            CornerRadius::same(14),
            t.card,
            Stroke::new(1.0, if app.ui.status_error { t.warning } else { t.card_border }),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(r.min + vec2(14.0, 8.0), galley, t.text);
    });
    note(ctx, "toast", Rect::from_min_size(pos, size));
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(TOAST_S - (now - since) + 0.05));
}
