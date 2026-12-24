//! Pages in other tabs give back their memory (Preferences › Performance › Release Inactive
//! Pages): a page not looked at for [`IDLE_S`] goes to sleep ([`photocraft_engine::sleep`]),
//! one at a time, on a worker; activating a sleeping page wakes it, with "Loading page…" over the
//! canvas and in the status bar until it is back. Auto does it on devices of 4 GB or less, and in
//! the browser with more than [`MANY_PAGES`] pages open on any device: a tab is killed well before
//! the device's memory runs out.
//!
//! A page sleeps only once its crash recovery checkpoint is current (where pages are
//! checkpointed), so sleeping never leaves its latest changes without one.

use std::collections::HashMap;

use photocraft_doc::DocId;
use photocraft_engine::jobs::{JobId, Started};
use photocraft_engine::prefs::ReleasePages;
use serde_json::json;

use crate::PhotocraftApp;

/// Seconds a page goes unseen before it sleeps.
pub const IDLE_S: f64 = 6.0;
/// "4 GB or less": devices report a little under their nominal memory.
const SMALL_DEVICE: u64 = 4_400 << 20;
/// Pages open past which the browser releases inactive ones on any device (Auto).
const MANY_PAGES: usize = 8;
const SLEEP: &str = "document.sleep";
const WAKE: &str = "document.wake";

#[derive(Default)]
pub struct PageSleep {
    /// When each page was last the active one (seconds, the app clock).
    seen: HashMap<DocId, f64>,
    sleeping: Option<JobId>,
    waking: Option<(DocId, JobId)>,
    /// Sleeping pages whose canvas caches were freed.
    freed: std::collections::HashSet<DocId>,
    /// When the pages' memory was last weighed, and whether it was over half the budget.
    weighed: (f64, bool),
    /// When an AI job last ran (seconds, the app clock).
    ai_used: f64,
    /// When the pages were last weighed for the loaded AI model, and whether it was too much.
    ai_weighed: (f64, bool),
}

/// Seconds a page goes unseen before it sleeps while the pages' memory is over half the budget
/// (a chapter opened at once on a phone), or the tab is over [`TAB_PRESSED`] of what the browser
/// lets it take.
const IDLE_PRESSED_S: f64 = 0.5;

/// The share of the tab's limit (`headroom::limit`, from the device's memory) past which pages
/// behind sleep at once on any device: the low-memory warning comes at four fifths, and the
/// browser kills the tab at the limit, which pages kept awake reach fast.
pub const TAB_PRESSED: f64 = 0.6;

/// Whether pages are released on this device.
pub fn enabled(app: &PhotocraftApp) -> bool {
    // The single-threaded browser build encodes on the page's thread: a page put to sleep would
    // stop it for seconds on the phones that need it most.
    if cfg!(target_arch = "wasm32") && !app.background_jobs {
        return false;
    }
    match app.session.prefs().performance.release_inactive_pages {
        ReleasePages::Always => true,
        ReleasePages::Never => false,
        // A browser tab is killed long before the device runs out (a Chromebook's at about 1 GB):
        // many pages open there sleep whatever the device has.
        ReleasePages::Auto => {
            crate::gpu_canvas::physical_memory().is_some_and(|b| b <= SMALL_DEVICE)
                || (cfg!(target_arch = "wasm32") && app.session.documents().len() > MANY_PAGES)
                || photocraft_raster::headroom::over(TAB_PRESSED)
        }
    }
}

/// Whether the status bar should leave job `command` out: putting a page to sleep is silent.
pub fn silent(command: &str) -> bool {
    command == SLEEP
}

/// The page being woken, for the canvas's "Loading page…".
pub fn waking(app: &PhotocraftApp) -> Option<String> {
    let st = app.session.active()?;
    st.sleeping.is_some().then(|| st.doc.name.clone())
}

/// GPU bytes the canvases of the open pages may hold together on a device of 4 GB or less, where
/// integrated graphics take them from the same memory: past it, the pages seen least recently let
/// go of theirs (`doc_switch`) and draw them again when shown.
const SMALL_DEVICE_CANVAS_BUDGET: u64 = 160 << 20;

/// Every frame: wake the active page if it sleeps; put one page unseen for [`IDLE_S`] to sleep.
pub fn tick(app: &mut PhotocraftApp, now: f64) {
    release_ai_model(app, now);
    if crate::gpu_canvas::physical_memory().is_some_and(|b| b <= SMALL_DEVICE) {
        crate::doc_switch::default_budget(app, SMALL_DEVICE_CANVAS_BUDGET);
    }
    let running = |app: &PhotocraftApp, j: JobId| app.session.job(j).is_some_and(|j| j.state == "running");
    if let Some(st) = app.session.active() {
        app.page_sleep.seen.insert(st.doc.id, now);
    }
    let open: std::collections::HashSet<DocId> = app.session.documents().iter().map(|st| st.doc.id).collect();
    app.page_sleep.seen.retain(|d, _| open.contains(d));
    // A page that just opened counts as seen now: a batch of files doesn't go to sleep as it lands.
    for d in &open {
        app.page_sleep.seen.entry(*d).or_insert(now);
    }
    // A page that just fell asleep lets go of its canvas textures and caches too.
    let asleep: Vec<DocId> = app.session.documents().iter().filter(|st| st.sleeping.is_some()).map(|st| st.doc.id).collect();
    for id in &asleep {
        if app.page_sleep.freed.insert(*id) {
            free_caches(app, *id);
        }
    }
    app.page_sleep.freed.retain(|d| asleep.contains(d));
    // Wake first, whatever the setting: a page asleep is useless until it is back.
    if app.page_sleep.waking.is_some_and(|(_, j)| !running(app, j)) {
        app.page_sleep.waking = None;
    }
    if app.page_sleep.waking.is_none()
        && let Some(st) = app.session.active()
        && let Some(sleeping) = st.sleeping.clone()
    {
        let (id, name) = (st.doc.id, st.doc.name.clone());
        let label = crate::i18n::fmt(tl!("Loading page “{name}”"), &[("name", name.as_str())]);
        let step = label.clone();
        let started = app.session.start_job_in_worker(
            WAKE,
            json!({"document": id.0}),
            &label,
            false,
            move |ctx| {
                ctx.progress(0.1, &step);
                photocraft_engine::sleep::decode(&sleeping)
            },
            move |s, (doc, history)| {
                s.wake(id, doc, history)?;
                Ok(json!({"document": id.0}))
            },
        );
        match started {
            Ok(Started::Job(j)) => app.page_sleep.waking = Some((id, j)),
            Ok(Started::Done(_)) => {}
            Err(e) => crate::notices::error(app, e.to_string()),
        }
    }
    if app.page_sleep.sleeping.is_some_and(|j| !running(app, j)) {
        app.page_sleep.sleeping = None;
    }
    if !enabled(app) || app.page_sleep.sleeping.is_some() || app.page_sleep.waking.is_some() {
        return;
    }
    // Weighing walks every tile: twice a second is enough.
    if now - app.page_sleep.weighed.0 >= 0.5 {
        let budget = app.session.prefs().performance.history_budget_bytes();
        let tab = photocraft_raster::headroom::over(TAB_PRESSED);
        app.page_sleep.weighed = (now, tab || app.session.pixel_bytes().saturating_add(ai_reserve(app)) > budget / 2);
    }
    let Some(index) = (0..app.session.documents().len()).find(|&i| sleepy(app, i, now)) else { return };
    let st = &app.session.documents()[index];
    let (id, revision, doc, history) = (st.doc.id, st.revision, st.doc.clone(), st.history.checkpoint());
    let started = app.session.start_job_in_worker(
        SLEEP,
        json!({"document": id.0}),
        tl!("Freeing memory"),
        false,
        move |_| photocraft_engine::sleep::encode(&doc, &history),
        move |s, sleeping| Ok(json!({"asleep": s.put_to_sleep(id, revision, sleeping)})),
    );
    if let Ok(Started::Job(j)) = started {
        app.page_sleep.sleeping = Some(j);
    }
}

/// Everything the app keeps for showing page `id`: canvas textures and caches, the Navigator's,
/// History snapshot thumbnails, the text Text Selection found. Showing it again makes them anew.
fn free_caches(app: &mut PhotocraftApp, id: DocId) {
    crate::doc_switch::evict(app, id);
    if let Some(release) = app.services.release_autosave.as_mut() {
        release(id.0);
    }
    app.navigator_textures.remove(&id);
    app.navigator_pending.remove(&id);
    app.navigator_bands.remove(&id);
    app.navigator_gpu.remove(&id);
    app.display_memo.remove(&id);
    app.snapshot_thumbs.retain(|(d, _), _| *d != id);
    app.snapshot_bands.retain(|(d, _), _| *d != id);
    crate::text_select_ui::forget(app, id);
}

/// "Loading page…" over the canvas while the active page wakes: it takes no input meanwhile.
pub fn overlay(app: &PhotocraftApp, ctx: &egui::Context) {
    let Some(name) = waking(app) else { return };
    let rect = app.last_canvas_rect;
    if !rect.is_positive() {
        return;
    }
    let t = crate::theme::Tokens::get(ctx);
    egui::Area::new(egui::Id::unique("page-waking")).order(egui::Order::Foreground).fixed_pos(rect.min).show(ctx, |ui| {
        let (r, _) = ui.allocate_exact_size(rect.size(), egui::Sense::click_and_drag());
        ui.painter().rect_filled(r, 0.0, t.dock.gamma_multiply(0.85));
        let card = egui::Rect::from_center_size(r.center(), egui::vec2(300.0_f32.min(r.width() - 24.0), 96.0));
        ui.painter().rect_filled(card, t.radius, t.card);
        ui.painter().rect_stroke(card, t.radius, egui::Stroke::new(1.0, t.card_border), egui::StrokeKind::Inside);
        let title = crate::i18n::fmt(tl!("Loading page “{name}”"), &[("name", name.as_str())]);
        ui.painter().text(card.center_top() + egui::vec2(0.0, 28.0), egui::Align2::CENTER_CENTER, title, crate::theme::semibold(14.0), t.text);
        ui.painter().text(card.center_top() + egui::vec2(0.0, 52.0), egui::Align2::CENTER_CENTER, tl!("It was freed to save memory"), egui::FontId::proportional(12.0), t.text_dim);
        // An indeterminate bar: decoding has no steps to count.
        let bar = egui::Rect::from_min_size(card.left_bottom() + egui::vec2(24.0, -22.0), egui::vec2(card.width() - 48.0, 4.0));
        ui.painter().rect_filled(bar, 2.0, t.card_border);
        let phase = (ctx.input(|i| i.time) * 0.8).fract() as f32;
        let w = bar.width() * 0.3;
        let x = bar.left() + (bar.width() + w) * phase - w;
        let seg = egui::Rect::from_min_max(egui::pos2(x.max(bar.left()), bar.top()), egui::pos2((x + w).min(bar.right()), bar.bottom()));
        if seg.width() > 0.0 {
            ui.painter().rect_filled(seg, 2.0, t.accent);
        }
        ctx.request_repaint();
    });
}

/// What a running AI job takes beside the pages (bytes): Manga LaMa's weights and working memory,
/// about 500 MB (`remove_ai_cmds::model`). A 4 GB Celeron with seven pages open died in Remove with
/// AI: with it counted, the pages behind go to sleep at once while it runs.
const AI_RESERVE: usize = 512 << 20;

/// The AI model's memory, while a job runs or it stays loaded after one.
fn ai_reserve(app: &PhotocraftApp) -> usize {
    if ai_running(app) || app.session.inpainter().is_some_and(|i| i.loaded()) { AI_RESERVE } else { 0 }
}

/// (The Remove tool's strokes too: left out, the model was let go after each one and the next read
/// its 200 MB and started a session again.)
fn ai_running(app: &PhotocraftApp) -> bool {
    app.session.jobs().iter().any(|j| crate::telemetry::is_ai_job(&j.command) || j.command == "paint.remove")
}

/// Seconds the AI model stays loaded after its last job: the next clean starts at once, but
/// 500 MB aren't kept for good (a 4 GB Celeron with seven pages open died with it loaded).
pub const AI_IDLE_S: f64 = 60.0;
/// The same with the model and the pages over half of Memory Usage (every 4 GB device): as the
/// browser ends its AI worker on those (`photocraft_ai_web`), a clean right after another still
/// finds it.
pub const AI_IDLE_PRESSED_S: f64 = 3.0;

/// Lets go of the AI model kept loaded after a job, once it has been idle for [`AI_IDLE_S`], or
/// [`AI_IDLE_PRESSED_S`] when memory is short. Whatever Release Inactive Pages says: it is not a
/// page.
fn release_ai_model(app: &mut PhotocraftApp, now: f64) {
    let Some(svc) = app.session.inpainter().cloned() else { return };
    if ai_running(app) {
        app.page_sleep.ai_used = now;
        return;
    }
    if !svc.loaded() {
        return;
    }
    // Weighing walks every tile: twice a second at most.
    if now - app.page_sleep.ai_weighed.0 >= 0.5 {
        let budget = app.session.prefs().performance.history_budget_bytes();
        app.page_sleep.ai_weighed = (now, app.session.pixel_bytes().saturating_add(AI_RESERVE) > budget / 2);
    }
    let idle = if app.page_sleep.ai_weighed.1 { AI_IDLE_PRESSED_S } else { AI_IDLE_S };
    if now - app.page_sleep.ai_used >= idle {
        svc.release();
    }
}

/// Whether page `index` should go to sleep now.
fn sleepy(app: &PhotocraftApp, index: usize, now: f64) -> bool {
    if !app.session.can_sleep(index) {
        return false;
    }
    let st = &app.session.documents()[index];
    let idle = if app.page_sleep.weighed.1 { IDLE_PRESSED_S } else { IDLE_S };
    let unseen = app.page_sleep.seen.get(&st.doc.id).is_some_and(|t| now - t >= idle);
    // Its latest changes have a crash recovery checkpoint, where pages are checkpointed.
    let checkpointed = app.services.autosave.is_none()
        || !app.session.prefs().file_handling.autosave
        || (app.services.autosave_unsaved_only && !st.is_dirty())
        || crate::prefs_ui::checkpointed_at(app, st.doc.id) == Some(st.revision);
    unseen && checkpointed && app.session.job_on(st.doc.id).is_none() && !app.session.has_stepped_jobs()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn app() -> PhotocraftApp {
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
        app.run("file.new", json!({"width": 40, "height": 30, "name": "uno"})).unwrap();
        app.run("layer.new.layer", json!({})).unwrap();
        app.run("select.rect", json!({"x": 2, "y": 2, "width": 10, "height": 8})).unwrap();
        app.run("edit.fill", json!({"color": "#336699"})).unwrap();
        app.run("file.new", json!({"width": 20, "height": 20, "name": "dos"})).unwrap();
        app.session.edit_prefs(|p| p.performance.release_inactive_pages = ReleasePages::Always);
        app
    }

    /// A loaded AI model: let go after a minute idle, after a few seconds where memory is short,
    /// never while an AI job runs.
    #[test]
    fn the_ai_model_is_let_go_after_it_idles_and_sooner_when_memory_is_short() {
        use photocraft_ai_lama::service::Inpainter as _;
        use std::sync::atomic::Ordering;
        let remove = photocraft_engine::remove_ai_cmds::ID;
        for (command, memory_mb, idle) in [(remove, 16_384, AI_IDLE_S), (remove, 1024, AI_IDLE_PRESSED_S), ("paint.remove", 16_384, AI_IDLE_S)] {
            let mut app = app();
            app.session.edit_prefs(|p| p.performance.memory_usage_mb = memory_mb);
            let fake = std::sync::Arc::new(photocraft_ai_lama::service::FakeInpainter::default());
            app.session.set_inpainter(Some(fake.clone()));
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let started = app.session.start_job_in_worker(
                command,
                json!({}),
                "Remove with AI",
                false,
                move |_| wait.recv().map_err(|e| photocraft_engine::EngineError::Other(e.to_string())),
                |_, ()| Ok(json!({})),
            );
            let Ok(Started::Job(job)) = started else { panic!("a job") };
            fake.held.store(true, Ordering::SeqCst);
            tick(&mut app, 100.0);
            tick(&mut app, 100.0 + AI_IDLE_S * 2.0);
            assert_eq!(fake.releases.load(Ordering::SeqCst), 0, "{command}, {memory_mb} MB: kept while the job runs");
            go.send(()).unwrap();
            let _ = app.session.wait_job(job);
            let _ = app.session.poll_jobs();
            let ended = 100.0 + AI_IDLE_S * 2.0;
            tick(&mut app, ended + idle - 0.1);
            assert_eq!(fake.releases.load(Ordering::SeqCst), 0, "{command}, {memory_mb} MB: still loaded before {idle} s");
            tick(&mut app, ended + idle);
            assert_eq!(fake.releases.load(Ordering::SeqCst), 1, "{memory_mb} MB: let go after {idle} s");
            assert!(!fake.loaded());
        }
    }

    /// Runs `tick` and lets the job it started finish.
    fn step(app: &mut PhotocraftApp, now: f64) {
        tick(app, now);
        for j in [app.page_sleep.sleeping, app.page_sleep.waking.map(|w| w.1)].into_iter().flatten() {
            let _ = app.session.wait_job(j);
        }
        let _ = app.session.poll_jobs();
    }

    #[test]
    fn an_unseen_page_sleeps_and_activating_it_wakes_it() {
        let mut app = app();
        let layers = app.session.documents()[0].doc.layer_count();
        step(&mut app, 0.0);
        assert!(!app.session.is_asleep(0), "seen a moment ago");
        app.page_sleep.seen.insert(app.session.documents()[0].doc.id, 0.0);
        step(&mut app, IDLE_S + 1.0);
        assert!(app.session.is_asleep(0), "unseen for a while");
        assert!(!app.session.is_asleep(1), "never the active one");
        assert!(waking(&app).is_none());
        app.session.set_active(0);
        assert_eq!(waking(&app).as_deref(), Some("uno"));
        step(&mut app, IDLE_S + 2.0);
        assert!(!app.session.is_asleep(0), "woken");
        assert_eq!(app.session.documents()[0].doc.layer_count(), layers);
    }

    #[test]
    fn a_sleeping_page_is_let_go() {
        let mut app = app();
        let st = &app.session.documents()[0];
        let doc = std::sync::Arc::downgrade(&st.doc);
        let layer = st.doc.layers.last().and_then(|l| l.surface()).map(|s| s.tiles().next().map(|(_, t)| std::sync::Arc::downgrade(t))).flatten();
        app.page_sleep.seen.insert(st.doc.id, 0.0);
        step(&mut app, IDLE_S + 1.0);
        assert!(app.session.is_asleep(0));
        step(&mut app, IDLE_S + 2.0);
        eprintln!("doc refs left: {}, tile refs left: {:?}", doc.strong_count(), layer.as_ref().map(std::sync::Weak::strong_count));
        assert_eq!(doc.strong_count(), 0, "something still holds the page");
        assert!(layer.is_none_or(|t| t.strong_count() == 0), "something still holds its pixels");
    }

    /// With 1 GB of Memory Usage (a 4 GB device), a page unseen for half a second stays awake,
    /// but sleeps as soon as an AI job runs: its model's memory counts against the pages'.
    #[test]
    fn pages_behind_sleep_at_once_while_an_ai_job_runs() {
        let mut app = app();
        app.session.edit_prefs(|p| p.performance.memory_usage_mb = 1024);
        app.page_sleep.seen.insert(app.session.documents()[0].doc.id, 0.0);
        step(&mut app, 0.6);
        step(&mut app, 1.2);
        assert!(!app.session.is_asleep(0), "no pressure: it waits for IDLE_S");
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let started = app.session.start_job_in_worker(
            photocraft_engine::remove_ai_cmds::ID,
            json!({}),
            "Remove with AI",
            false,
            move |_| wait.recv().map_err(|e| photocraft_engine::EngineError::Other(e.to_string())),
            |_, ()| Ok(json!({})),
        );
        assert!(matches!(started, Ok(Started::Job(_))));
        app.page_sleep.seen.insert(app.session.documents()[0].doc.id, 1.2);
        tick(&mut app, 1.8);
        step(&mut app, 1.9);
        assert!(app.session.is_asleep(0), "the AI job's memory: it sleeps at once");
        go.send(()).unwrap();
    }

    /// A tab over three fifths of its limit (a 4 GB laptop: 1.4 of 2.4 GB) puts the pages behind
    /// to sleep after half a second, on Auto, whatever the device's memory and the pages' share.
    #[test]
    fn pages_behind_sleep_at_once_when_the_tab_nears_its_limit() {
        use photocraft_raster::headroom;
        let _turn = crate::memory_warning::LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut app = app();
        app.session.edit_prefs(|p| {
            p.performance.release_inactive_pages = ReleasePages::Auto;
            p.performance.memory_usage_mb = 16_384;
        });
        headroom::set_limit(Some(2400 << 20));
        headroom::set_page_memory(1000 << 20);
        app.page_sleep.seen.insert(app.session.documents()[0].doc.id, 0.0);
        step(&mut app, 0.6);
        step(&mut app, 1.2);
        let small = crate::gpu_canvas::physical_memory().is_some_and(|b| b <= SMALL_DEVICE);
        assert!(small || !app.session.is_asleep(0), "under the mark: it waits for IDLE_S");
        headroom::set_page_memory(1500 << 20);
        app.page_sleep.seen.insert(app.session.documents()[0].doc.id, 1.2);
        step(&mut app, 1.8);
        step(&mut app, 2.4);
        headroom::set_limit(None);
        headroom::set_page_memory(0);
        assert!(app.session.is_asleep(0), "over the mark: it sleeps at once");
    }

    #[test]
    fn never_means_never() {
        let mut app = app();
        app.session.edit_prefs(|p| p.performance.release_inactive_pages = ReleasePages::Never);
        step(&mut app, 0.0);
        step(&mut app, IDLE_S * 10.0);
        assert!(!app.session.is_asleep(0));
    }

    #[test]
    fn putting_a_page_to_sleep_is_silent() {
        assert!(silent(SLEEP) && !silent(WAKE));
    }
}
