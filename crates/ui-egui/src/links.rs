//! Project links: the Help menu, the About dialog and the start screen open these.

use serde_json::{Value, json};

use crate::PhotocraftApp;

/// How a chapter is cleaned and lettered, step by step (in Spanish, for the people who use it most).
pub const GUIDE: &str = "https://capichan.com/capishot/guia/";
pub const GITHUB: &str = "https://github.com/ChoqueCastroLD/capishot";
pub const ISSUES: &str = "https://github.com/ChoqueCastroLD/capishot/issues";
pub const PSD_COMPILER: &str = "https://github.com/ChoqueCastroLD/psd-compiler-cli";
pub const UPSTREAM: &str = "https://github.com/storytold/photocraft";

/// Help-menu link commands: (id, url). Labels live in `menus::UI_COMMANDS`.
pub const COMMANDS: &[(&str, &str)] = &[("help.guide", GUIDE), ("help.github", GITHUB), ("help.reportIssue", ISSUES), ("help.psdCompiler", PSD_COMPILER), ("help.upstream", UPSTREAM)];

pub fn url_for(id: &str) -> Option<&'static str> {
    COMMANDS.iter().find(|c| c.0 == id).map(|c| c.1)
}

/// Open `url` in the system browser (a new tab on the web) and note it in the status bar. Prefers
/// the platform `open_url` service (reliable on Windows/macOS/Linux); falls back to `ctx.open_url`.
pub fn open(app: &mut PhotocraftApp, ctx: &egui::Context, url: &str) -> Value {
    let opened = app.services.open_url.as_ref().map(|f| f(url).is_ok()).unwrap_or(false);
    if !opened {
        ctx.open_url(egui::OpenUrl::new_tab(url));
    }
    let template = "Opened {url}";
    app.ui.status = crate::i18n::fmt(tl!(template), &[("url", url)]);
    json!({"url": url})
}

/// The guide and the projects as links, centred, as many to a row as fit (a phone's start screen
/// takes two rows). Clicks route through [`open`] (the platform browser service) rather than
/// `ui.hyperlink_to`, which uses the unreliable `ctx.open_url`.
pub fn link_row(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let t = crate::theme::Tokens::get(ui.ctx());
    let links = [(tl!("Quick Guide for Scans"), GUIDE), (tl!("GitHub"), GITHUB), (tl!("psd-compiler"), PSD_COMPILER), (tl!("Based on PhotoCraft"), UPSTREAM)];
    let font = egui::FontId::proportional(12.5);
    let sep = "  ·  ";
    let width_of = |text: &str| ui.painter().layout_no_wrap(text.into(), font.clone(), t.text).size().x;
    let mut rows: Vec<(f32, Vec<(&str, &str)>)> = Vec::new();
    for link in links {
        let (gap, width) = (width_of(sep), width_of(link.0));
        match rows.last_mut() {
            Some((total, row)) if *total + gap + width <= ui.available_width() => {
                *total += gap + width;
                row.push(link);
            }
            _ => rows.push((width, vec![link])),
        }
    }
    let mut clicked: Option<&str> = None;
    for (width, row) in rows {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
            for (i, (label, url)) in row.into_iter().enumerate() {
                if i > 0 {
                    ui.label(egui::RichText::new(sep).font(font.clone()).color(t.text_faint));
                }
                if ui.link(egui::RichText::new(label).font(font.clone()).color(t.accent)).on_hover_text(url).clicked() {
                    clicked = Some(url);
                }
            }
        });
    }
    if let Some(url) = clicked {
        open(app, ui.ctx(), url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_open_through_the_platform_service() {
        // Issue #14: links (Help menu, start-page links) must open in the browser.
        // They route through the `open_url` service rather than the unreliable `ctx.open_url`.
        use std::sync::{Arc, Mutex};
        let opened: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let rec = opened.clone();
        let services = crate::Services {
            open_url: Some(Box::new(move |u: &str| {
                rec.lock().unwrap().push(u.to_string());
                Ok(())
            })),
            ..Default::default()
        };
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), services);
        let ctx = egui::Context::default();
        // Every Help-menu link id reaches the service with its URL.
        for (id, url) in COMMANDS {
            crate::menus::invoke(&mut app, &ctx, id, json!({})).unwrap();
            assert_eq!(opened.lock().unwrap().last().map(String::as_str), Some(*url), "{id}");
        }
        // The direct open() helper (start-page links) also uses it.
        open(&mut app, &ctx, PSD_COMPILER);
        assert_eq!(opened.lock().unwrap().last().map(String::as_str), Some(PSD_COMPILER));
    }

    /// On a phone's start screen none runs off the side.
    #[test]
    fn links_that_do_not_fit_in_a_row_go_to_the_next() {
        use egui_kittest::kittest::Queryable as _;
        let labels = ["Quick Guide for Scans", "GitHub", "psd-compiler", "Based on PhotoCraft"];
        for (width, rows) in [(800.0, 1), (320.0, 2)] {
            let app = PhotocraftApp::new(photocraft_engine::Session::new(), Default::default());
            let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(width, 200.0)).build_ui_state(|ui, app| link_row(app, ui), app);
            h.run();
            let mut tops: Vec<i32> = Vec::new();
            for label in labels {
                let r = h.get_by_label(label).rect();
                assert!(r.left() >= 0.0 && r.right() <= width, "{label}: {r:?} in {width}");
                tops.push(r.top().round() as i32);
            }
            tops.dedup();
            assert_eq!(tops.len(), rows, "{width}: {tops:?}");
        }
    }

    #[test]
    fn help_menu_lists_links_then_separator_then_system_info_and_about() {
        let app = PhotocraftApp::new(photocraft_engine::Session::new(), Default::default());
        let help: Vec<String> = crate::menus::menu_items(&app).into_iter().filter(|i| i.path == ["Help"]).map(|i| i.id).collect();
        assert_eq!(help, ["help.guide", "help.github", "help.reportIssue", "help.psdCompiler", "help.upstream", "help.terms", "---", "help.systemInfo", "help.about"]);
        for (id, _) in COMMANDS {
            assert!(crate::menus::is_live(id) && crate::menus::is_enabled(&app, id), "{id}");
        }
    }

    #[test]
    fn link_commands_open_their_urls() {
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), Default::default());
        let ctx = egui::Context::default();
        for (id, url) in [
            ("help.guide", "https://capichan.com/capishot/guia/"),
            ("help.github", "https://github.com/ChoqueCastroLD/capishot"),
            ("help.psdCompiler", "https://github.com/ChoqueCastroLD/psd-compiler-cli"),
            ("help.upstream", "https://github.com/storytold/photocraft"),
        ] {
            let r = crate::menus::invoke(&mut app, &ctx, id, serde_json::json!({})).unwrap();
            assert_eq!(r["url"], url);
            assert_eq!(app.ui.status, format!("Opened {url}"));
        }
    }
}
