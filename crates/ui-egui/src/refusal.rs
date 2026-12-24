//! What the engine refused, in the words of the person who asked for it. Its own texts are for
//! agents (in English, naming commands and parameters) and reach the status line from every place
//! that runs a command, where they told people nothing: they painted the same stroke twenty times.
//! Here they become a sentence in their language, and the ones that stop someone a notice they can
//! see too, with the button that does what it takes when one thing does.

use photocraft_doc::{LayerContent, LayerId};
use serde_json::{Value, json};

use crate::PhotocraftApp;
use crate::i18n::{fmt, t};
use crate::notices::NoticeAction;

/// Tags the notice: one refusal at a time.
pub(crate) const TAG: &str = "refused";

/// How a refusal is told, besides the status line.
enum Told {
    /// No more: a key pressed with nothing for it to do stops nobody.
    Quietly,
    /// In a notice, with the button that does what it takes.
    InNotice(Option<NoticeAction>),
}

/// Twice per frame (after the shortcuts, and after the canvas and the panels): a refusal that has
/// just reached the status line.
pub(crate) fn tick(app: &mut PhotocraftApp) {
    let Some((text, Told::InNotice(fix))) = say(app) else { return };
    app.ui.notices.retain(|n| n.tag.as_deref() != Some(TAG));
    let id = crate::notices::post(app, text, Vec::new(), true, None);
    if let Some(n) = app.ui.notices.iter_mut().find(|n| n.id == id) {
        n.tag = Some(TAG.into());
        n.actions = fix.into_iter().collect();
    }
}

/// The status line's refusal, now in words.
pub(crate) fn quietly(app: &mut PhotocraftApp) {
    say(app);
}

fn say(app: &mut PhotocraftApp) -> Option<(String, Told)> {
    if app.ui.status.is_empty() {
        return None;
    }
    let said = explain(app, &app.ui.status)?;
    app.ui.status.clone_from(&said.0);
    app.ui.status_error = true;
    Some(said)
}

fn fix(label: &str, command: &str, params: Value) -> Option<NoticeAction> {
    Some(NoticeAction { label: label.into(), command: command.into(), params })
}

/// The engine's text `raw` said to a person, and how. `None`: not a refusal known here.
fn explain(app: &PhotocraftApp, raw: &str) -> Option<(String, Told)> {
    let (command, why) = match raw.strip_prefix("command `").and_then(|r| r.split_once("` is not available right now: ")) {
        Some((id, why)) => (Some(id), why),
        None => (None, raw),
    };
    let st = app.session.active();
    let named = |text: &str, layer: &str| fmt(text, &[("layer", layer)]);
    let quiet = match why {
        "no document open" | "no active document" | "no document" => tl!("Open an image first"),
        "no selection" => tl!("Nothing is selected"),
        "nothing to undo" => tl!("Nothing to Undo"),
        "nothing to redo" => tl!("Nothing to Redo"),
        "the clipboard is empty" => tl!("The clipboard is empty"),
        _ => "",
    };
    if !quiet.is_empty() {
        return Some((quiet.into(), Told::Quietly));
    }
    let (text, fix) = match why {
        "no active layer" => (tl!("Choose a layer in the Layers panel first").into(), None),
        "a document must keep at least one layer" => (tl!("This is the only layer, and a document needs at least one").into(), None),
        "select the text or object to clean" => (tl!("Select what to clean first").into(), None),
        "no work path" => (tl!("There is no path yet").into(), None),
        "Could not copy: the selected area is empty" => (tl!("There is nothing to copy there on this layer").into(), None),
        photocraft_engine::hidden_target::HIDDEN => {
            let st = st?;
            let id = st.active_layer?;
            let hidden = on_the_way(&st.doc, id, |l| !l.visible);
            let show = fix("Show Layer", "layer.setProps", json!({"layers": hidden, "visible": true})).filter(|_| !hidden.is_empty());
            (named(tl!("The layer “{layer}” is hidden"), &st.doc.layer(id)?.name), show)
        }
        _ if why.starts_with("active layer is ") || why.starts_with("filters need a pixel layer") => {
            let l = st.and_then(|st| st.doc.layer(st.active_layer?))?;
            let text = if matches!(l.content, LayerContent::Group(_)) {
                tl!("“{layer}” is a group, with no pixels of its own. Choose a layer inside it or make a new one")
            } else {
                tl!("“{layer}” has no pixels to edit. Choose another layer or make a new one")
            };
            (named(text, &l.name), fix("New Layer", "layer.new.layer", json!({})).filter(|_| !why.starts_with("filters")))
        }
        _ if why.contains("; set \"sampleAllLayers\": true") => {
            (tl!("This layer has nothing here. Turn on Sample All Layers or choose the layer with the page").into(), None)
        }
        _ if why.contains("the stroke is outside the canvas") => (tl!("This stroke is outside the page").into(), None),
        _ if why.contains("the stroke doesn't cover anything") => match st?.doc.selection {
            Some(_) => (tl!("This stroke is outside the selection").into(), fix("Deselect", "select.deselect", json!({}))),
            None => (tl!("This stroke covers nothing that can change").into(), None),
        },
        _ if why.contains("nothing is left around the stroke") => (tl!("Nothing is left around this stroke to fill it from").into(), None),
        _ => {
            if let Some(layer) = between(why, "layer \"", "\" is locked").or_else(|| between(why, "layer \"", "\" is position-locked")) {
                let locked = st.and_then(|st| Some(on_the_way(&st.doc, st.active_layer?, |l| l.locks != photocraft_doc::Locks::default()))).unwrap_or_default();
                let free = json!({"transparency": false, "pixels": false, "position": false, "artboard": false, "all": false});
                let unlock = fix("Unlock", "layer.setProps", json!({"layers": locked, "locks": free})).filter(|_| !locked.is_empty());
                (named(tl!("The layer “{layer}” is locked"), layer), unlock)
            } else if let Some(job) = between(why, "“", "” is still running on this document") {
                (fmt(tl!("{job} is still working on this page: wait for it to finish or cancel it (Esc)"), &[("job", t(job))]), None)
            } else {
                let id = command?;
                let label = crate::shortcut_dispatch::label(id);
                let label = crate::i18n::tr_id(crate::i18n::current(), id, &label);
                return Some((fmt(tl!("{label} is not available: {reason}"), &[("label", label), ("reason", t(why))]), Told::Quietly));
            }
        }
    };
    Some((text, Told::InNotice(fix)))
}

/// What `text` holds between `open` and the last `close`.
fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let from = text.find(open)? + open.len();
    let to = text.rfind(close)?;
    text.get(from..to)
}

/// The ids of layer `id` and of the groups around it that `f` holds for: what hides or locks it.
fn on_the_way(doc: &photocraft_doc::Document, id: LayerId, f: impl Fn(&photocraft_doc::Layer) -> bool) -> Vec<u64> {
    let Some(path) = doc.path_of(id) else { return Vec::new() };
    (1..=path.len()).filter_map(|n| doc.layer_at(path.get(..n)?)).filter(|l| f(l)).map(|l| l.id.0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> PhotocraftApp {
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
        app.run("file.new", json!({"width": 80, "height": 60, "background": "white"})).unwrap();
        app.ui.notices.clear();
        app
    }

    /// A command that fails, as every caller reports it.
    fn fail(app: &mut PhotocraftApp, id: &str, p: Value) -> String {
        app.ui.status = app.run(id, p).unwrap_err();
        tick(app);
        app.ui.status.clone()
    }

    /// The notice's button: it solves it, and the notice goes.
    fn press(app: &mut PhotocraftApp) {
        let n = app.ui.notices.iter().find(|n| n.tag.as_deref() == Some(TAG)).unwrap();
        let (id, a) = (n.id, n.actions[0].clone());
        crate::notices::act(app, &egui::Context::default(), id, a);
        assert!(app.ui.notices.is_empty() && !app.ui.status_error, "{}", app.ui.status);
    }

    #[test]
    fn a_locked_or_hidden_layer_says_so_and_the_button_solves_it() {
        let mut app = app();
        let inside = json!({"points": [[10, 10], [20, 10]], "size": 6});
        // The Background moves once unlocked.
        let said = fail(&mut app, "layer.translate", json!({"dx": 5, "dy": 0}));
        assert!(said.starts_with("The layer “") && said.ends_with("is locked"), "{said}");
        press(&mut app);
        app.run("layer.translate", json!({"dx": 5, "dy": 0})).unwrap();
        // Through its group: what is locked is unlocked.
        app.run("layer.new.layer", json!({"name": "ink"})).unwrap();
        app.run("layer.new.groupFromLayers", json!({"name": "all"})).unwrap();
        app.run("layer.setProps", json!({"locked": true})).unwrap();
        app.run("layer.select", json!({"name": "ink"})).unwrap();
        assert_eq!(fail(&mut app, "paint.stroke", inside.clone()), "The layer “ink” is locked");
        press(&mut app);
        app.run("paint.stroke", inside.clone()).unwrap();
        app.run("layer.setProps", json!({"visible": false})).unwrap();
        assert_eq!(fail(&mut app, "paint.stroke", inside.clone()), "The layer “ink” is hidden");
        press(&mut app);
        app.run("paint.stroke", inside).unwrap();
    }

    /// Whoever sent the command has its error, and nobody clicked.
    #[test]
    fn a_script_s_refusal_stays_in_the_status_line() {
        let mut app = app();
        let (req, _rx) = crate::control::ControlRequest::new("engine.execute", json!({"command": "layer.translate", "params": {"dx": 5, "dy": 0}}));
        let crate::control::Outcome::Done(r) = crate::control::handle(&mut app, &egui::Context::default(), &req) else { panic!("a job") };
        assert!(r.to_string().contains("locked"), "{r}");
        tick(&mut app);
        assert!(app.ui.status.ends_with("is locked") && app.ui.notices.is_empty(), "{}", app.ui.status);
    }

    #[test]
    fn what_people_meet_names_no_command() {
        let mut app = app();
        app.run("layer.new.group", json!({"name": "bubbles"})).unwrap();
        let said = fail(&mut app, "paint.stroke", json!({"points": [[10, 10]], "size": 6}));
        assert!(said.contains("“bubbles” is a group"), "{said}");
        press(&mut app);
        app.run("paint.stroke", json!({"points": [[10, 10]], "size": 6})).unwrap();
        app.run("select.rect", json!({"x": 60, "y": 40, "width": 10, "height": 10})).unwrap();
        assert_eq!(fail(&mut app, "paint.remove", json!({"points": [[10, 10]], "size": 6})), "This stroke is outside the selection");
        press(&mut app);
        assert!(app.session.active().unwrap().doc.selection.is_none());
        for _ in 0..2 {
            assert_eq!(fail(&mut app, "paint.remove", json!({"points": [[-900, -900]], "size": 6})), "This stroke is outside the page");
        }
        assert_eq!(app.ui.notices.len(), 1, "one refusal at a time");
        app.ui.notices.clear();
        // One nobody wrote a sentence for keeps its reason, not its id.
        app.ui.status = "command `layer.mergeDown` is not available right now: some reason".into();
        tick(&mut app);
        assert_eq!(app.ui.status, "Merge Down is not available: some reason");
        // A key with nothing to do stops nobody: no notice for it.
        crate::shortcut_dispatch::dispatch(&mut app, &egui::Context::default(), "select.deselect");
        tick(&mut app);
        assert_eq!(app.ui.status, "Nothing is selected");
        app.run("file.close", json!({})).unwrap();
        assert_eq!(fail(&mut app, "layer.delete", json!({})), "Open an image first");
        assert!(app.ui.notices.is_empty(), "{:?}", app.ui.notices[0].title);
        // Anything else is left as it is.
        app.ui.status = "Saved page.psd".into();
        app.ui.status_error = false;
        tick(&mut app);
        assert!(!app.ui.status_error && app.ui.status == "Saved page.psd");
    }
}
