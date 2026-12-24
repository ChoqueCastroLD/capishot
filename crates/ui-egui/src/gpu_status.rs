//! GPU health in the shell (#243, #4): when the wgpu device is lost or reports an error, the
//! GPU canvas is dropped and every document keeps drawing through the CPU compositor and egui
//! textures, with a recovery warning. After an error Retry GPU builds a new GPU canvas on the same
//! device (#6577); after a loss the CPU canvas stays for the rest of the session. Also runs the desktop app's
//! "started" hook once the first frames have rendered (the crash-safe startup marker), and
//! provides the Help › System Info text (including the monitor profile in use).

use serde_json::json;

use crate::PhotocraftApp;

/// Notice title when the device was lost.
pub const LOST_MESSAGE: &str = "GPU device was lost; using the CPU renderer.";
/// Notice title when the device reported an error (out of memory, validation, internal).
pub const ERROR_MESSAGE: &str = "GPU error; using the CPU renderer.";
/// Frames after which startup counts as done even if a document never drew.
const STARTED_MAX_FRAMES: u64 = 120;

/// Hook run once the app has rendered its first frames (see [`PhotocraftApp::on_started`]).
pub type StartedHook = Box<dyn FnOnce(&mut PhotocraftApp)>;

/// Out-of-memory errors after which the GPU canvas is rebuilt by itself; past them the CPU
/// renderer stays until the user chooses Retry GPU, so a document that never fits doesn't rebuild
/// the canvas on every frame.
pub const OOM_AUTO_RETRIES: u32 = 3;

/// Per-frame check: switch to the CPU canvas when the GPU faulted, and run the started hook. An
/// out-of-memory error on a device that still works is not the end of the GPU for the session
/// (#6564): the dropped canvas freed its memory, so a new one is built at once and the views
/// redraw through it, up to [`OOM_AUTO_RETRIES`] times.
pub fn check(app: &mut PhotocraftApp, ctx: &egui::Context) {
    crate::ai_gpu_guard::sync(app);
    if let Some(fault) = app.gpu.as_ref().and_then(|g| g.fault()) {
        fall_back(app, &fault);
        if fault.is_out_of_memory() && app.gpu_oom_retries < OOM_AUTO_RETRIES && can_retry_now(app) {
            app.gpu_oom_retries += 1;
            if retry_now(app) {
                log::warn!("{fault}; rebuilt the GPU canvas (automatic retry {} of {OOM_AUTO_RETRIES})", app.gpu_oom_retries);
                app.ui.gpu_fallback_notice = None;
            }
        }
        ctx.request_repaint();
    }
    if app.started.is_some() {
        // Deferred hosts may use frames 1–2 for font setup. Keep the conservative frame-3 wait
        // even for prepared contexts, so the window has presented and a launch document has
        // drawn its canvas (or the GPU path was abandoned).
        let drawn = app.session.documents().is_empty() || !app.perf.last_refresh.is_empty() || app.gpu.is_none();
        if app.frame >= 3 && (drawn || app.frame >= STARTED_MAX_FRAMES) {
            if let Some(hook) = app.started.take() {
                hook(app);
            }
        } else {
            ctx.request_repaint();
        }
    }
}

/// End-of-frame check of the device the window itself draws with (#3438). Once wgpu reports it
/// lost (a driver reset, for example after the PC slept, or a GPU reset during an AI run on
/// DirectML), egui-wgpu can't draw another frame: one with shapes panics creating its staging
/// buffers (#1215), and one without leaves a frozen window whose close button opens an
/// unsaved-changes prompt nobody can see. So this frame and every later one draw nothing; the
/// first writes every unsaved document to crash recovery, waits for the writes, and closes the
/// window without asking once all of them are saved. The desktop app then starts again in a new
/// process ([`relaunch_after_loss`]: the event loop can't be made again in this one), which
/// reopens the documents, the saved ones from their files. If a write fails (a full disk, say)
/// the app stays open with the documents in memory and tries again every
/// [`RECOVERY_RETRY_SECS`]: closing would lose them.
pub fn check_window(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let Some((device, health)) = app.window_device.as_ref() else { return };
    // A loss while the app sat idle or the PC slept is noticed here, before the next frame.
    health.probe(device);
    if !health.device_lost() {
        return;
    }
    ctx.graphics_mut(|g| *g = Default::default());
    let now = ctx.input(|i| i.time);
    let first = !app.window_lost;
    if first {
        app.window_lost = true;
        let reason = health.fault().map_or_else(|| "GPU device lost".to_string(), |f| f.to_string());
        let then = if cfg!(target_arch = "wasm32") { "reloading on the CPU canvas" } else { "closing" };
        log::error!("{reason}: the window can't be drawn any more; saving unsaved documents for recovery and {then}");
        // Lost during an AI run: its models run on the CPU from the next start on.
        crate::ai_gpu_guard::note_gpu_lost(app);
    }
    // In the browser the page reloads instead (the web shell, as for a lost WebGL context): its
    // documents reopen from crash recovery. Closing it lost the user's place, and a phone's tab
    // (WebGPU lost under memory pressure) just closed.
    if cfg!(target_arch = "wasm32") {
        return;
    }
    if !first {
        match app.window_recovery_retry {
            // Saved, and the close is on its way.
            None => return,
            Some(at) if now < at => {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64((at - now).max(0.0)));
                return;
            }
            Some(_) => {}
        }
    }
    match save_for_recovery(app, ctx) {
        Ok(()) => {
            app.window_recovery_retry = None;
            app.allow_close = true;
            // The saved documents reopen from their files; the others from recovery.
            let files = app.session.documents().iter().filter(|d| !d.is_dirty()).filter_map(|d| d.path.clone()).collect();
            *RELAUNCH.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(files);
            crate::hosted::send(ctx, egui::ViewportCommand::Close);
        }
        Err(e) => {
            log::error!("{e}; keeping the documents open and trying again in {RECOVERY_RETRY_SECS} s");
            app.window_recovery_retry = Some(now + RECOVERY_RETRY_SECS);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(RECOVERY_RETRY_SECS));
        }
    }
}

/// Seconds between attempts to save unsaved work for recovery after the window's device was lost.
pub const RECOVERY_RETRY_SECS: f64 = 2.0;

/// Set when the window closed because its device was lost: the files to open again.
static RELAUNCH: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

/// The window closed because its GPU device was lost, with its work saved: the files of the
/// documents that were saved, to open in the new process (the unsaved ones come back from
/// recovery). `None`: it closed for another reason.
pub fn relaunch_after_loss() -> Option<Vec<String>> {
    RELAUNCH.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
}

/// Write every document with unsaved changes to crash recovery (Capishot's checkpoint writer,
/// `prefs_ui::tick`), whatever the autosave timer, and report whether each is known to be on
/// disk at its current revision. Until then the caller keeps the documents open and retries.
pub fn save_for_recovery(app: &mut PhotocraftApp, ctx: &egui::Context) -> Result<(), String> {
    if app.services.autosave.is_none() {
        return Err("no crash-recovery autosave".into());
    }
    crate::prefs_ui::autosave_now(app);
    crate::prefs_ui::tick(app, ctx);
    let pending = crate::prefs_ui::recovery_pending(app);
    if pending.is_empty() { Ok(()) } else { Err(format!("waiting for recovery checkpoints of {}", pending.join(", "))) }
}

/// Drop the GPU canvas after `fault`: free its resources, send every view through the CPU
/// path, record why, and tell the user. Documents are untouched.
pub fn fall_back(app: &mut PhotocraftApp, fault: &photocraft_gpu::Fault) {
    if fault.is_lost() {
        crate::ai_gpu_guard::note_gpu_lost(app);
    }
    let Some(gpu) = app.gpu.take() else { return };
    // The GPU canvas is gone (that's this error); the switch to the CPU is `render_path`'s line.
    log::error!("{fault}; GPU canvas dropped");
    gpu.release();
    app.gpu_fault = Some(fault.clone());
    // Canvas caches pointed at GPU textures: rebuild them as egui textures.
    app.canvases.clear();
    // Viewport pages lived on the GPU too: their work stops, and the CPU canvas draws instead.
    app.streams.clear();
    app.proxy_uploaded = None;
    app.prefs_rt.gpu_style = None;
    app.perf.gpu = false;
    crate::render_path::note_app(app, Some(crate::render_path::CpuReason::from_fault(fault)));
    // The CPU canvas has no GPU memory budget: GPU Memory Full no longer applies.
    app.perf.gpu_layer_fit = None;
    app.perf.gpu_info.canvas = "cpu".into();
    app.perf.gpu_info.lost = Some(fault.to_string());
    let title = if fault.is_lost() { LOST_MESSAGE } else { ERROR_MESSAGE };
    // Unsaved work goes to crash recovery now, not at the next autosave: a lost device is often
    // the start of a crash (the browser may drop the tab next).
    crate::prefs_ui::autosave_now(app);
    queue_fallback_notice(app, fault.to_string());
    app.ui.status = tl!(title).to_string();
    app.ui.status_error = true;
}

/// English diagnostics for issue reports (Copy and the control API), independent of UI language.
pub fn system_info(app: &PhotocraftApp) -> Vec<String> {
    crate::i18n::with_language(crate::i18n::Lang::EN, || system_info_ui(app))
}

/// Help › System Info's on-screen text: version, platform and the graphics state.
pub fn system_info_ui(app: &PhotocraftApp) -> Vec<String> {
    let mut v = vec![format!("Capishot {}", photocraft_engine::build_info::long_version()), {
        let template = "Platform: {os} {arch}";
        crate::i18n::fmt(tl!(template), &[("os", std::env::consts::OS), ("arch", std::env::consts::ARCH)])
    }];
    // What a person sends so their sessions can be found in the usage statistics.
    v.push(match crate::telemetry::support_code() {
        Some(code) => crate::i18n::fmt(tl!("Support code: {code}"), &[("code", &code)]),
        None => tl!("Support code: none (usage statistics are off)").to_string(),
    });
    v.extend(app.perf.gpu_info.lines());
    v.extend(crate::monitor_status::summary_lines(app));
    if let Some(path) = log_file() {
        let template = "Log file: {path}";
        v.push(crate::i18n::fmt(tl!(template), &[("path", path)]));
    }
    v.push(String::new());
    v.extend(app.perf_window.lines(&app.perf.gpu_info));
    v
}

static LOG_FILE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The app's log file, for System Info (the desktop app sets it once it is open).
pub fn set_log_file(path: String) {
    let _ = LOG_FILE.set(path);
}

/// The log file [`set_log_file`] named.
pub fn log_file() -> Option<&'static str> {
    LOG_FILE.get().map(String::as_str)
}

/// The `help.systemInfo` result: the same facts as JSON.
pub fn system_info_json(app: &PhotocraftApp) -> serde_json::Value {
    json!({
        "version": photocraft_engine::build_info::long_version(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "gpu": app.perf.gpu_info,
        "monitor": app.session.color.monitor_status(),
        "displays": app.session.color.display_statuses(),
        "lines": system_info(app),
    })
}

/// Queue the same recovery warning for startup and runtime failures.
pub fn queue_fallback_notice(app: &mut PhotocraftApp, reason: impl Into<String>) {
    app.ui.gpu_fallback_notice = Some(reason.into());
}

/// Whether Retry GPU can build a new GPU canvas now: the canvas was dropped after an error (out
/// of memory, validation) on a device that still works. After a loss, or a GPU start that
/// failed, only a restart can try the GPU again.
fn can_retry_now(app: &PhotocraftApp) -> bool {
    app.gpu_render_state.is_some() && app.gpu_fault.as_ref().is_some_and(|f| !f.is_lost())
}

/// Build a new GPU canvas on the device the dropped one used, with a fresh health flag, and send
/// the views back through it (#6577). Returns whether the canvas is active again.
fn retry_now(app: &mut PhotocraftApp) -> bool {
    let Some(rs) = app.gpu_render_state.clone() else { return false };
    app.set_wgpu(rs);
    if !app.gpu_active() {
        return false;
    }
    log::info!("GPU canvas rebuilt after {}", app.gpu_fault.as_ref().map_or_else(String::new, ToString::to_string));
    app.gpu_fault = None;
    // The CPU canvas's egui textures: rebuild every view on the GPU.
    app.canvases.clear();
    app.proxy_uploaded = None;
    crate::render_path::note_app(app, None);
    app.perf.gpu_info.lost = None;
    app.ui.status = tl!("GPU acceleration resumed.").to_string();
    app.ui.status_error = false;
    true
}

/// Store the next-launch choice without restarting or risking unsaved documents. Retry GPU after
/// an error on a working device also builds a new GPU canvas at once (see [`retry_now`]).
fn choose_recovery(app: &mut PhotocraftApp, retry: bool) -> Result<(), String> {
    app.run(
        "prefs.set",
        json!({"values": {
            "performance.renderingMode": if retry { "gpu" } else { "cpu" },
            "performance.useGpu": retry,
            "performance.gpuBackend": "auto"
        }}),
    )?;
    crate::prefs_ui::save_preferences(app)?;
    app.ui.gpu_fallback_notice = None;
    if retry && can_retry_now(app) && retry_now(app) {
        return Ok(());
    }
    if retry {
        crate::notices::post(
            app,
            "GPU retry scheduled",
            vec!["Save your work and restart Capishot to retry GPU acceleration. CPU rendering remains active for this session.".into()],
            false,
            None,
        );
    }
    Ok(())
}

/// Once a frame: the WebGL canvas's pipelines are built one at a time ([`GpuCanvas::warm_up`]);
/// one that took too long is reported (`gpu_lost`, cause `slow_pipelines`). The canvas stays on
/// the graphics card: a first visit builds shaders slowly on a good card too, and should the
/// browser drop the context, the page asks how to reload.
pub fn warm_up(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let Some(gpu) = app.gpu.as_ref() else { return };
    if gpu.warm_up() {
        ctx.request_repaint_after(std::time::Duration::from_millis(120));
    }
    if !app.gpu_slow_noted
        && let Some(ms) = gpu.slow_pipelines()
    {
        app.gpu_slow_noted = true;
        record_gpu_lost(app, "slow_pipelines", 1, Some(ms));
    }
}

/// [`save_for_recovery`] for every open document, saved or not: the page reloads after its
/// graphics context was lost, and what was open comes back from crash recovery (the browser
/// otherwise keeps checkpoints of unsaved work only).
pub fn save_all_for_recovery(app: &mut PhotocraftApp, ctx: &egui::Context) -> Result<(), String> {
    if app.services.autosave.is_none() {
        return Err("no crash-recovery autosave".into());
    }
    app.services.autosave_unsaved_only = false;
    crate::prefs_ui::autosave_now(app);
    crate::prefs_ui::tick(app, ctx);
    let pending = crate::prefs_ui::recovery_pending_all(app);
    if pending.is_empty() { Ok(()) } else { Err(format!("waiting for recovery checkpoints of {}", pending.join(", "))) }
}

/// Whether a WebGL renderer is too weak for the GPU canvas (its shaders took seconds to build
/// and the browser dropped the context): software rendering, old Intel HD Graphics (up to the
/// 4600) and GMA, or textures under 8192 px a side. Such a device starts on the CPU canvas.
pub fn weak_webgl(renderer: &str, max_texture: u32) -> bool {
    if max_texture > 0 && max_texture < 8192 {
        return true;
    }
    let r = renderer.to_lowercase();
    if ["swiftshader", "basic render", "llvmpipe", "softpipe", "software"].iter().any(|w| r.contains(w)) || r.contains("gma") {
        return true;
    }
    if let Some(at) = r.find("hd graphics")
        && r.contains("intel")
    {
        // "Intel(R) HD Graphics 4000", "Intel HD Graphics" (no number: Ironlake, Sandy Bridge's
        // lowest); "HD Graphics 520"/"620" (Skylake on) are fine.
        let digits: String = r[at + "hd graphics".len()..].trim_start().chars().take_while(char::is_ascii_digit).collect();
        return digits.parse::<u32>().map_or(true, |n| (1000..=4600).contains(&n));
    }
    false
}

/// The page's address `href` with `cpu=1` (the CPU canvas), its query and hash kept.
pub fn cpu_url(href: &str) -> String {
    let (base, hash) = match href.split_once('#') {
        Some((b, h)) => (b, Some(h)),
        None => (href, None),
    };
    let has = base.split_once('?').is_some_and(|(_, q)| q.split('&').any(|kv| kv == "cpu" || kv.starts_with("cpu=")));
    let mut url = base.to_string();
    if !has {
        url.push(if base.contains('?') { '&' } else { '?' });
        url.push_str("cpu=1");
    }
    if let Some(h) = hash {
        url.push('#');
        url.push_str(h);
    }
    url
}

/// The page's address `href` without `cpu` (the CPU canvas) in its query, the rest kept.
pub fn gpu_url(href: &str) -> String {
    let (base, hash) = match href.split_once('#') {
        Some((b, h)) => (b, Some(h)),
        None => (href, None),
    };
    let mut url = match base.split_once('?') {
        Some((path, q)) => {
            let kept: Vec<&str> = q.split('&').filter(|kv| !kv.is_empty() && *kv != "cpu" && !kv.starts_with("cpu=")).collect();
            if kept.is_empty() { path.to_string() } else { format!("{path}?{}", kept.join("&")) }
        }
        None => base.to_string(),
    };
    if let Some(h) = hash {
        url.push('#');
        url.push_str(h);
    }
    url
}

/// Whether a page whose graphics context was lost at `since` should reload now: crash recovery
/// holds every unsaved document (`saved`), or 8 s passed.
pub fn ready_to_reload(saved: bool, since: f64, now: f64) -> bool {
    saved || now - since >= 8000.0
}

/// The class of the window's GPU for the usage statistics ("webgl", "webgpu", a native backend).
pub fn api_class(app: &PhotocraftApp) -> &'static str {
    match app.perf.gpu_info.backend.to_lowercase().as_str() {
        "gl" | "gles" | "webgl" => "webgl",
        "browserwebgpu" | "webgpu" => "webgpu",
        "vulkan" => "vulkan",
        "dx12" => "dx12",
        "metal" => "metal",
        _ => "unknown",
    }
}

/// The `gpu_lost` usage event (see [`crate::telemetry::Recorder::gpu_lost`]).
pub fn record_gpu_lost(app: &PhotocraftApp, cause: &str, n: u32, ms: Option<f64>) {
    let api = api_class(app);
    let gpu = crate::telemetry::gpu_vendor_class(0, &app.perf.gpu_info.adapter);
    let phase = crate::perf_span::top(0.0);
    let fault = app.window_device.as_ref().and_then(|(_, health)| health.fault());
    crate::telemetry::with(|r| {
        r.gpu_lost(api, gpu, cause, phase, n, ms);
        if let Some(fault) = &fault {
            r.gpu_lost_reason(cause, fault.detail());
        }
    });
}

/// Recovery is an explicit choice; the CPU document renderer stays active while the user works.
pub fn show_fallback(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let Some(reason) = app.ui.gpu_fallback_notice.clone() else { return };
    let retry_now = can_retry_now(app);
    let t = crate::theme::Tokens::get(ctx);
    let mut choice = None;
    egui::Window::new(tl!("Switched to CPU rendering"))
        .id(egui::Id::unique("gpu-fallback-warning"))
        // Over the panels a page opened after it brings (the Properties card hid its buttons).
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .default_width(440.0)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label(egui::RichText::new(tl!("GPU acceleration could not continue. Your documents are unchanged.")).color(t.warning));
            ui.label(tl!("Capishot is using the CPU image compositor. The window may still use your graphics adapter."));
            ui.collapsing(tl!("Details"), |ui| {
                ui.label(&reason);
            });
            if retry_now {
                ui.label(tl!("Retry GPU tries the graphics processor again now."));
            } else {
                ui.label(tl!("Retry GPU requires a restart. Save your work first."));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                use crate::widgets::{ButtonRole, DialogButton};
                let buttons =
                    [DialogButton::new(ButtonRole::Default, tl!("Keep Using CPU"), 150.0), DialogButton::new(ButtonRole::Alternate, tl!("Retry GPU"), 120.0)];
                if let Some(role) = crate::widgets::dialog_buttons(ui, &buttons) {
                    choice = Some(role == ButtonRole::Alternate);
                }
            });
        });
    if let Some(retry) = choice
        && let Err(error) = choose_recovery(app, retry)
    {
        crate::notices::error(app, error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_info_copy_and_api_stay_english_in_czech_ui() {
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
        app.perf.gpu_info.adapter = "Test GPU".into();
        app.perf.gpu_info.preference = "auto".into();
        let english = crate::i18n::with_language(crate::i18n::Lang::EN, || system_info(&app));
        crate::i18n::with_language(crate::i18n::Lang::from_code("cs").unwrap(), || {
            assert_eq!(system_info(&app), english, "clipboard diagnostics include English monitor profiles too");
            let result = crate::menus::invoke(&mut app, &egui::Context::default(), "help.systemInfo", json!({})).unwrap();
            assert_eq!(result["info"]["lines"], json!(english));
            assert_eq!(crate::i18n::current().code(), "cs", "diagnostics restore the drawing language");
            let screen = system_info_ui(&app);
            let cs = crate::i18n::current();
            let adapter = crate::i18n::fmt(crate::i18n::tr(cs, "Graphics adapter: {adapter}"), &[("adapter", "Test GPU")]);
            assert!(screen.contains(&adapter), "{screen:?}");
            let profile = crate::i18n::tr(cs, "Monitor profile: {profile}").split('{').next().unwrap_or_default();
            assert!(screen.iter().any(|line| line.starts_with(profile)), "{screen:?}");
            assert!(english.iter().any(|line| line == "GPU backend preference: auto"));
        });
    }

    #[test]
    fn system_info_translates_empty_and_stored_auto_only_for_display() {
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
        // Hardware names are opaque even when they happen to match a lookup key.
        app.perf.gpu_info.adapter = "auto".into();
        crate::i18n::with_language(crate::i18n::Lang::from_code("cs").unwrap(), || {
            let empty = system_info_ui(&app);
            app.perf.gpu_info.preference = "auto".into();
            app.perf.gpu_info.selected = "auto".into();
            assert_eq!(system_info_ui(&app), empty);
            let cs = crate::i18n::current();
            let adapter = crate::i18n::fmt(crate::i18n::tr(cs, "Graphics adapter: {adapter}"), &[("adapter", "auto")]);
            assert!(empty.contains(&adapter), "{empty:?}");
            let preference = crate::i18n::fmt(crate::i18n::tr(cs, "GPU backend preference: {backend}"), &[("backend", crate::i18n::tr(cs, "auto"))]);
            assert!(empty.contains(&preference), "{empty:?}");
            assert_eq!(app.perf.gpu_info.preference, "auto");
            assert_eq!(app.perf.gpu_info.selected, "auto");
        });
    }

    #[test]
    fn weak_webgl_renderers_start_on_the_cpu() {
        for weak in [
            "ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero) (0x0000C0DE)), SwiftShader driver)",
            "ANGLE (Microsoft, Microsoft Basic Render Driver Direct3D11 vs_5_0 ps_5_0, D3D11)",
            "ANGLE (Intel, Intel(R) HD Graphics 4000 Direct3D11 vs_5_0 ps_5_0, D3D11-10.18.10.4358)",
            "ANGLE (Intel, Intel(R) HD Graphics Direct3D11 vs_4_1 ps_4_1, D3D11)",
            "Mobile Intel(R) 4 Series Express Chipset Family (GMA 4500MHD)",
            "llvmpipe (LLVM 15.0.7, 256 bits)",
        ] {
            assert!(weak_webgl(weak, 16384), "{weak}");
        }
        for fine in [
            "ANGLE (Intel, Intel(R) HD Graphics 620 Direct3D11 vs_5_0 ps_5_0, D3D11)",
            "ANGLE (Intel, Intel(R) UHD Graphics 630 Direct3D11 vs_5_0 ps_5_0, D3D11)",
            "ANGLE (NVIDIA, NVIDIA GeForce GTX 1060 Direct3D11 vs_5_0 ps_5_0, D3D11)",
            "Adreno (TM) 640",
            "",
        ] {
            assert!(!weak_webgl(fine, 16384), "{fine}");
        }
        assert!(weak_webgl("Adreno (TM) 640", 4096), "small textures");
    }

    #[test]
    fn the_cpu_url_keeps_the_query_and_hash() {
        assert_eq!(cpu_url("https://x.test/capishot/"), "https://x.test/capishot/?cpu=1");
        assert_eq!(cpu_url("https://x.test/?lang=es#{\"files\":[]}"), "https://x.test/?lang=es&cpu=1#{\"files\":[]}");
        assert_eq!(cpu_url("https://x.test/?cpu=1"), "https://x.test/?cpu=1");
    }

    #[test]
    fn a_lost_page_waits_for_recovery_at_most_a_while() {
        assert!(!ready_to_reload(false, 0.0, 100.0));
        assert!(ready_to_reload(true, 0.0, 100.0));
        assert!(ready_to_reload(false, 0.0, 9000.0));
    }

    #[test]
    fn the_gpu_url_drops_only_the_cpu_flag() {
        assert_eq!(gpu_url("https://x.test/capishot/?cpu=1"), "https://x.test/capishot/");
        assert_eq!(gpu_url("https://x.test/?lang=es&cpu=1#{\"files\":[]}"), "https://x.test/?lang=es#{\"files\":[]}");
        assert_eq!(gpu_url("https://x.test/?cpu&lang=es"), "https://x.test/?lang=es");
        assert_eq!(gpu_url("https://x.test/capishot/"), "https://x.test/capishot/");
    }

    #[test]
    fn fallback_warning_keeps_reason_in_inspectable_state() {
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), crate::Services::default());
        queue_fallback_notice(&mut app, "device unavailable");
        let state = serde_json::to_value(&app.ui).unwrap();
        assert_eq!(state["gpu_fallback_notice"], "device unavailable");
        assert_eq!(crate::control::inspect(&app, &egui::Context::default())["gpuFallbackNotice"], "device unavailable");
    }

    #[test]
    fn failed_preference_save_keeps_recovery_warning_open() {
        let services = crate::Services { save_prefs: Some(Box::new(|_| Err("disk full".into()))), ..Default::default() };
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), services);
        queue_fallback_notice(&mut app, "GPU fault");
        assert!(choose_recovery(&mut app, true).is_err());
        assert_eq!(app.ui.gpu_fallback_notice.as_deref(), Some("GPU fault"));
        assert!(app.ui.notices.is_empty());
    }

    #[test]
    fn recovery_choices_save_next_launch_mode_without_restarting() {
        let saves = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = saves.clone();
        let services = crate::Services {
            save_prefs: Some(Box::new(move |_| {
                count.set(count.get() + 1);
                Ok(())
            })),
            ..Default::default()
        };
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), services);
        queue_fallback_notice(&mut app, "device unavailable");
        choose_recovery(&mut app, false).unwrap();
        assert!(!app.session.prefs().performance.use_gpu);
        assert_eq!(app.session.prefs().get("performance.renderingMode"), Some(json!("cpu")));
        assert!(app.ui.gpu_fallback_notice.is_none());
        crate::prefs_ui::tick(&mut app, &egui::Context::default());
        assert_eq!(saves.get(), 1, "recovery choice writes once");
        choose_recovery(&mut app, true).unwrap();
        assert!(app.session.prefs().performance.use_gpu);
        assert_eq!(app.session.prefs().get("performance.renderingMode"), Some(json!("gpu")));
        assert!(app.gpu.is_none());
        crate::prefs_ui::tick(&mut app, &egui::Context::default());
        assert_eq!(saves.get(), 2, "retry choice writes once");
    }

    /// #6564: an out-of-memory error on a device that still works rebuilds the GPU canvas by itself,
    /// with no notice and the documents untouched, a few times a session; then the CPU renderer
    /// stays until Retry GPU. Other errors and a loss still fall back at once.
    #[test]
    fn out_of_memory_rebuilds_the_gpu_canvas_by_itself() {
        let _gpu = photocraft_testkit::gpu_lock();
        let rs = std::panic::catch_unwind(|| egui_kittest::wgpu::create_render_state(crate::gpu_canvas::wgpu_setup(), Default::default()));
        let Ok(rs) = rs else {
            eprintln!("skipping: no GPU adapter");
            return;
        };
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), Default::default());
        app.set_wgpu(rs);
        app.run("file.new", json!({"width": 64, "height": 48})).unwrap();
        let ctx = egui::Context::default();
        let oom = || photocraft_gpu::Fault::Error("Out of Memory".into());
        for n in 1..=OOM_AUTO_RETRIES {
            app.gpu_health().unwrap().mark(oom());
            check(&mut app, &ctx);
            assert!(app.gpu_active(), "retry {n}: the GPU canvas is back");
            assert!(app.gpu_health().unwrap().is_ok(), "retry {n}: with a fresh health flag");
            assert_eq!(app.perf.gpu_info.canvas, "gpu");
            assert!(app.ui.gpu_fallback_notice.is_none(), "retry {n}: no recovery dialog");
            assert_eq!(app.session.documents().len(), 1);
        }
        // Past the limit the CPU renderer stays and the dialog offers Retry GPU.
        app.gpu_health().unwrap().mark(oom());
        check(&mut app, &ctx);
        assert!(!app.gpu_active() && app.ui.gpu_fallback_notice.is_some());
        assert_eq!(app.perf.gpu_info.canvas, "cpu");

        // A validation error is not retried by itself.
        let rs = egui_kittest::wgpu::create_render_state(crate::gpu_canvas::wgpu_setup(), Default::default());
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), Default::default());
        app.set_wgpu(rs);
        app.run("file.new", json!({"width": 64, "height": 48})).unwrap();
        app.gpu_health().unwrap().mark(photocraft_gpu::Fault::Error("Validation Error".into()));
        check(&mut app, &ctx);
        assert!(!app.gpu_active() && app.ui.gpu_fallback_notice.is_some());
    }

    /// #6577: after a GPU error on a device that still works (out of memory, validation), Retry
    /// GPU builds a new GPU canvas at once, without a restart or closing documents. After a loss
    /// the device can't be used again, so the retry still waits for the next launch.
    #[test]
    fn retry_gpu_after_an_error_rebuilds_the_canvas_without_a_restart() {
        let _gpu = photocraft_testkit::gpu_lock();
        let rs = std::panic::catch_unwind(|| egui_kittest::wgpu::create_render_state(crate::gpu_canvas::wgpu_setup(), Default::default()));
        let Ok(rs) = rs else {
            eprintln!("skipping: no GPU adapter");
            return;
        };
        let services = crate::Services { save_prefs: Some(Box::new(|_| Ok(()))), ..Default::default() };
        let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), services);
        app.set_wgpu(rs);
        app.run("file.new", json!({"width": 64, "height": 48})).unwrap();
        let ctx = egui::Context::default();
        // An error on a live device (one not retried by itself, see #6564): Retry GPU rebuilds
        // the canvas now.
        app.gpu_health().unwrap().mark(photocraft_gpu::Fault::Error("Validation Error".into()));
        check(&mut app, &ctx);
        assert!(!app.gpu_active() && app.ui.gpu_fallback_notice.is_some());
        assert!(can_retry_now(&app));
        choose_recovery(&mut app, true).unwrap();
        assert!(app.gpu_active(), "Retry GPU rebuilt the GPU canvas");
        assert!(app.gpu_health().unwrap().is_ok(), "with a fresh health flag");
        assert_eq!(app.perf.gpu_info.canvas, "gpu");
        assert_eq!((app.perf.gpu_info.lost.as_deref(), app.perf.gpu_fallback.as_deref()), (None, None));
        assert_eq!(app.ui.status, "GPU acceleration resumed.");
        assert!(app.ui.gpu_fallback_notice.is_none() && app.ui.notices.is_empty(), "no restart notice");
        assert_eq!(app.session.documents().len(), 1, "the document stayed open");
        // A loss: the device can't be reused, so the retry is scheduled for the next launch.
        app.gpu_health().unwrap().mark(photocraft_gpu::Fault::Lost("simulated".into()));
        check(&mut app, &ctx);
        assert!(!can_retry_now(&app));
        choose_recovery(&mut app, true).unwrap();
        assert!(!app.gpu_active());
        assert_eq!(app.ui.notices.len(), 1, "the restart notice");
    }
}
