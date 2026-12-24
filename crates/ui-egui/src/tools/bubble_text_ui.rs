//! The Bubble Text Remover tool (J group): a click or tap inside a speech bubble removes its text
//! without AI (`edit.removeBubbleText`), and its options bar (Sample All Layers, On a new layer,
//! the text tolerance: automatic or a colour difference).

use photocraft_doc::DocId;
use photocraft_engine::bubble_text_cmds::ID;
use photocraft_engine::jobs::{JobEvent, JobOutcome};
use serde_json::{Value, json};

use crate::PhotocraftApp;
use crate::state::Tool;
use crate::theme::Tokens;

/// The tolerance a cleared Auto starts from.
const MANUAL_TOLERANCE: f32 = 48.0;

/// The click's parameters from the tool's options.
pub fn params(app: &PhotocraftApp, x: f64, y: f64) -> Value {
    let o = &app.ui.tool_options;
    let tol = if o.bubble_text_tolerance >= 1.0 { json!(o.bubble_text_tolerance.clamp(1.0, 255.0).round()) } else { json!("auto") };
    json!({"x": x.floor(), "y": y.floor(), "tolerance": tol, "sampleAll": o.sample_all.bubble_text, "newLayer": o.bubble_text_new_layer})
}

/// What a refusal tells the user (English, translated where it is shown).
pub fn refusal(e: &str) -> &'static str {
    if e.contains("notPlain") {
        photocraft_engine::bubble_text_cmds::NOT_PLAIN
    } else if e.contains("noBubble") {
        "No speech bubble here: tap inside one"
    } else if e.contains("noText") {
        "No text found in this bubble"
    } else {
        "Couldn't remove the text in this bubble"
    }
}

/// A click at document `(x, y)`. Returns false for other tools.
pub fn click(app: &mut PhotocraftApp, tool: Tool, x: f64, y: f64) -> bool {
    if tool != Tool::BubbleTextRemover {
        return false;
    }
    let p = params(app, x, y);
    // The bubble before is still being cleaned: this one follows it. (Refused, going from bubble to
    // bubble lost clicks on a page that takes a second each.)
    if let Some(j) = app.session.active_job().filter(|j| j.command == ID)
        && let Some(doc) = j.document
    {
        app.bubble_clicks.push_back((doc, p));
    } else {
        run(app, p);
    }
    true
}

fn run(app: &mut PhotocraftApp, p: Value) {
    match app.run(ID, p) {
        Err(e) => refuse(app, &e),
        Ok(_) => app.ui.notices.retain(|n| n.tag.as_deref() != Some(NOTICE_TAG)),
    }
}

/// Every frame: the next bubble that waits on this page, once nothing runs on it. (Another page's
/// wait until it is shown again.)
pub(crate) fn tick(app: &mut PhotocraftApp) {
    if app.bubble_clicks.is_empty() {
        return;
    }
    let open: Vec<DocId> = app.session.documents().iter().map(|st| st.doc.id).collect();
    app.bubble_clicks.retain(|(d, _)| open.contains(d));
    let Some(doc) = app.session.active().map(|st| st.doc.id) else { return };
    if app.session.job_on(doc).is_none()
        && let Some(at) = app.bubble_clicks.iter().position(|(d, _)| *d == doc)
        && let Some((_, p)) = app.bubble_clicks.remove(at)
    {
        run(app, p);
    }
}

fn refuse(app: &mut PhotocraftApp, e: &str) {
    // Another job has the page, or the layer is locked: `crate::refusal` says which.
    if e.contains("is still running") || e.contains("is locked") {
        app.ui.status = e.to_owned();
        app.ui.status_error = true;
        return;
    }
    let why = refusal(e);
    app.ui.status = crate::i18n::t(why).to_string();
    app.ui.status_error = true;
    // A notice too: on a phone the status line is hidden.
    app.ui.notices.retain(|n| n.tag.as_deref() != Some(NOTICE_TAG));
    let id = crate::notices::post(app, why, Vec::new(), true, None);
    let with_ai = e.contains("notPlain") && app.session.inpainter().is_some();
    if let Some(n) = app.ui.notices.iter_mut().find(|n| n.id == id) {
        n.tag = Some(NOTICE_TAG.into());
        n.actions = with_ai.then(|| crate::notices::NoticeAction { label: "Remove with AI".into(), command: "tool:RemoveAi".into(), ..Default::default() }).into_iter().collect();
    }
}

/// A click that ran as a background job (the browser threads build's worker pool) and was
/// refused: the same notice as at once. Cancelled (Esc), the ones waiting on its page go too. True
/// when the event was the tool's refusal.
pub fn on_job_event(app: &mut PhotocraftApp, e: &JobEvent) -> bool {
    if e.command != ID {
        return false;
    }
    match &e.outcome {
        JobOutcome::Failed(err) => {
            refuse(app, err);
            true
        }
        JobOutcome::Cancelled => {
            app.bubble_clicks.retain(|(d, _)| Some(*d) != e.document);
            false
        }
        JobOutcome::Done(_) => false,
    }
}

/// Tags the tool's refusal notice (one at a time).
pub const NOTICE_TAG: &str = "bubbleTextRemover";

fn opt(ui: &mut egui::Ui, text: &str) {
    let t = Tokens::get(ui.ctx());
    let label = ui.label(egui::RichText::new(crate::i18n::t(text)).color(t.text_dim).size(12.0));
    crate::widgets::scrub_option_label(ui, &label);
}

/// The options bar.
pub fn options_bar(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let o = &mut app.ui.tool_options;
    crate::widgets::checkbox(ui, &mut o.sample_all.bubble_text, tl!("Sample All Layers"));
    crate::widgets::checkbox(ui, &mut o.bubble_text_new_layer, tl!("On a new layer"));
    crate::widgets::vline(ui, 22.0);
    opt(ui, "Tolerance:");
    let mut auto = o.bubble_text_tolerance < 1.0;
    if crate::widgets::checkbox(ui, &mut auto, tl!("Auto"))
        .on_hover_text(tl!("How different from the bubble's background a pixel must be to count as text; Auto measures it from the bubble"))
        .clicked()
    {
        o.bubble_text_tolerance = if auto { 0.0 } else { MANUAL_TOLERANCE };
    }
    if !auto {
        crate::widgets::value_field(ui, &mut o.bubble_text_tolerance, 1.0..=255.0, "", 50.0);
    }
    crate::widgets::vline(ui, 22.0);
    opt(ui, "Click inside a speech bubble to remove its text");
}
