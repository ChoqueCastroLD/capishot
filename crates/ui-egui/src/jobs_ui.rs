//! Background jobs in the shell (#210): long commands and file opens run on worker threads (see
//! `photocraft_engine::jobs`) while the window keeps drawing at full frame rate.
//!
//! - [`run`] starts a job-capable command in the background (when [`PhotocraftApp::background_jobs`]
//!   is on: the desktop app; tests and the web run inline as before).
//! - [`tick`] (every frame) applies finished jobs, reports failures, answers control requests
//!   waiting on a job, finishes background opens and keeps frames coming while anything runs.
//! - [`status_progress`] draws the status-bar progress with a Cancel button; [`dialog`] the modal
//!   progress window for jobs that lock the active document (filters, Content-Aware Fill, …),
//!   shown after a short delay so quick jobs don't flash it. Esc cancels.
//! - Files opening in the background get a document tab at once ([`OpenTab`]); its canvas area
//!   shows the progress, and closing the tab cancels the open.
//! - Saves encode and write on a worker ([`start_save`], #2017); the document is locked
//!   meanwhile, and the save is recorded when the job ends. With Preferences › File Handling ›
//!   Save in Background on (the default) you keep working while the file is written, the progress
//!   in the document's tab and the status bar; off, the save runs in the foreground (#6207): the
//!   modal progress dialog shows at once and no shortcut or tool input reaches the app until the
//!   file is complete ([`foreground_save`]).
//!
//! The canvas keeps showing the pre-job state: workers never touch the session's documents.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::Sender;

use egui::{Color32, Rect, RichText, Sense, Stroke, vec2};
use photocraft_doc::DocId;
use photocraft_engine::jobs::{JobCtx, JobEvent, JobId, JobInfo, JobOutcome, OPEN_JOB, OpenSource, Started};
use serde_json::{Value, json};

use crate::theme::Tokens;
use crate::{ControlResponse, ExportSettings, PhotocraftApp, SaveFileFn, notices};

/// Delay before the modal progress dialog appears (quick jobs finish without it).
pub const DIALOG_DELAY_MS: f64 = 250.0;

/// Time a frame gives jobs done a step at a time on the UI thread (`Session::step_jobs`): three
/// times what the rest of the last frame took, within these bounds. A frame that is quick to draw
/// keeps the page at display rate; one slow to draw (a software-rendered page) doesn't make the
/// job take many times longer than it would in one go.
const STEP_BUDGET_MS: (f64, f64) = (8.0, 64.0);

/// [`STEP_BUDGET_MS`] for a frame starting at `now`, from the last one (`JobsUi::stepped`).
fn step_budget(jobs: &mut JobsUi, now: f64) -> f64 {
    let (min, max) = STEP_BUDGET_MS;
    match jobs.stepped {
        Some((start, took)) => (3.0 * (now - start - took)).clamp(min, max),
        None => min,
    }
}

/// A file opening in the background: shown as a document tab with progress.
#[derive(Clone, Debug)]
pub struct OpenTab {
    pub job: JobId,
    /// Display name (the file name).
    pub name: String,
    /// Where it was read from (File › Save writes back there; added to Open Recent).
    pub path: Option<String>,
    /// The tab position it goes to when it opens (a file dropped on the tabs); `None`: the end.
    pub slot: Option<usize>,
    /// Its place in a set of files opened together, when it is one of several (see [`OpenOrder`]).
    pub order: Option<OpenOrder>,
    /// A PSD/PSB's merged image, reduced, once the job has read it: shown in the tab while the
    /// layers are built.
    pub preview: Option<photocraft_engine::jobs::PreviewSlot>,
    /// The preview on the GPU, and the document's size (drawn by [`open_card`]).
    pub texture: Option<PreviewTexture>,
    /// Once the preview shows, it shows alone: no card, a thin progress bar along the canvas's
    /// top (the embed API's `open(…, {quiet: true})`).
    pub quiet: bool,
    /// The file's size when its bytes were handed over (0: the worker reads a path), for the usage
    /// statistics.
    pub bytes: usize,
    /// Memory its decode may take while it runs, for a set opening within
    /// [`JobsUi::open_budget`] ([`pump_opens`]); 0 elsewhere.
    pub reserve: u64,
}

/// An opening file's preview on the GPU, and its document's size.
#[derive(Clone)]
pub struct PreviewTexture(egui::TextureHandle, egui::Vec2);

impl std::fmt::Debug for PreviewTexture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PreviewTexture").field(&self.1).finish()
    }
}

/// A file's place in a set opened together (File › Open with several files, paths on the command
/// line, the OS's "open these documents"): the set's tabs end up in its order whatever order the
/// background opens finish in (#3248), small files first otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenOrder {
    /// The set, from [`begin_batch`].
    pub batch: u64,
    /// The file's position in the set.
    pub seq: usize,
}

/// A set of files opened together: where its tabs start and which members have opened.
#[derive(Clone, Debug)]
pub(crate) struct OpenBatch {
    id: u64,
    /// The tab position of the set's first document: after the documents and opens there when it
    /// started.
    base: usize,
    /// The `seq` of every member whose document is in place.
    opened: Vec<usize>,
}

/// The job command of a background save.
pub const SAVE_JOB: &str = "file.save";

const ENCODING: u8 = 0;
const WRITING: u8 = 1;
const CANCELLED: u8 = 2;

/// A save worker's stage, shared between the worker and the UI.
#[derive(Debug, Default)]
pub struct SaveState {
    stage: AtomicU8,
    finished: AtomicBool,
    /// How the file looks, read by the worker right after writing it.
    stamp: std::sync::Mutex<Option<crate::FileStamp>>,
}

impl SaveState {
    /// Cancel unless writing has started; false once it has.
    fn try_cancel(&self) -> bool {
        matches!(self.stage.compare_exchange(ENCODING, CANCELLED, Ordering::AcqRel, Ordering::Acquire), Ok(_) | Err(CANCELLED))
    }

    /// The worker has returned (or unwound): nothing of this save can still touch the file.
    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }
}

/// Marks the worker finished when the work closure is dropped, which also covers a panic.
struct WorkerDone(Arc<SaveState>);

impl Drop for WorkerDone {
    fn drop(&mut self) {
        self.0.finished.store(true, Ordering::Release);
    }
}

/// What a save worker gets (see [`crate::Services::save_file`]): the job's progress and
/// cancellation, and [`commit`](Self::commit), the point after which the save can no longer
/// be cancelled.
pub struct SaveCtl {
    pub job: JobCtx,
    state: Arc<SaveState>,
}

impl SaveCtl {
    pub fn progress(&self, fraction: f32, message: &str) {
        self.job.progress(fraction, message);
    }

    /// `Err` once the save was cancelled: stop, write nothing.
    pub fn check(&self) -> Result<(), String> {
        if self.job.cancelled() || self.state.stage.load(Ordering::Acquire) == CANCELLED { Err(SAVE_CANCELLED.into()) } else { Ok(()) }
    }

    /// Call once, right before replacing the file. `Ok`: the save can no longer be cancelled
    /// (Cancel and Esc are refused) and must run to the end; `Err`: it was cancelled first and
    /// nothing may be written.
    pub fn commit(&self) -> Result<(), String> {
        self.check()?;
        self.state.stage.compare_exchange(ENCODING, WRITING, Ordering::AcqRel, Ordering::Acquire).map(|_| ()).map_err(|_| SAVE_CANCELLED.into())
    }
}

/// The error a cancelled save worker returns.
const SAVE_CANCELLED: &str = "cancelled";

/// A save running in the background: what to record once the file is written.
#[derive(Clone, Debug)]
pub struct SaveJob {
    pub job: JobId,
    pub doc: DocId,
    /// The document's revision when the save started (the job locks it against edits).
    pub revision: u64,
    pub path: String,
    /// A copy leaves the document's path and unsaved state alone.
    pub copy: bool,
    /// An automation save records without firing user-configured hooks.
    pub automation: bool,
    pub state: Arc<SaveState>,
    /// The job has ended (cancelled, say) but its worker may still be running: kept until it
    /// returns, so quitting and another save to the same file wait for it.
    pub ended: bool,
    /// Started with Save in Background off: the app waits for it under the modal progress dialog
    /// (see [`foreground_save`]).
    pub foreground: bool,
}

/// The shell's job bookkeeping.
#[derive(Default)]
pub struct JobsUi {
    /// Jobs that ended in hosted frames, for the host API (`embed::full_frame` takes them).
    pub(crate) hosted_ended: Vec<JobEvent>,
    /// Control replies waiting for a job to end.
    pub(crate) waiters: Vec<(JobId, Sender<ControlResponse>)>,
    /// Background opens, in tab order.
    pub opens: Vec<OpenTab>,
    /// Pixel memory the open documents may take on a device whose browser kills a page early (the
    /// web shell sets it on a phone or 4 GB device). Set: files open one at a time ([`pump_opens`]).
    pub open_budget: Option<u64>,
    /// How many files of a set decode at once within [`Self::open_budget`] (the web shell: its
    /// worker pool's threads but one, which frames need); 0 counts as 1.
    pub open_parallel: usize,
    /// Files of a set waiting for their turn ([`pump_opens`]).
    pub(crate) queued: std::collections::VecDeque<QueuedOpen>,
    /// Sets whose files are still being read ([`PhotocraftApp::open_arriving`]).
    pub(crate) arriving: Vec<ArrivingSet>,
    /// Members of the running queue so far.
    pub(crate) queue_started: usize,
    /// The document of the first member (in its set's order) of the sets opening, which stays
    /// shown while the others land, and its place in its set.
    pub(crate) queue_first: Option<(DocId, usize)>,
    /// When the last frame's step of the jobs done a step at a time started, and how long it
    /// took (see [`STEP_BUDGET_MS`]).
    stepped: Option<(f64, f64)>,
    /// Sets of files opened together that still have members opening (see [`OpenOrder`]).
    pub(crate) batches: Vec<OpenBatch>,
    /// The id of the next set.
    next_batch: u64,
    /// Background saves.
    pub saves: Vec<SaveJob>,
    /// The window was asked to close while a save was writing: close it once none is left.
    pub close_after_saves: bool,
    /// The open tab shown in the canvas area instead of the active document.
    pub focus: Option<JobId>,
    /// The job the latest [`run`] started (the control channel waits on it).
    pub(crate) last_started: Option<JobId>,
    /// Exports encoded in the background, waiting to be handed to the writer ([`produce_files`]).
    pub(crate) files: Vec<FilesJob>,
    /// A place decoding in the background ([`PhotocraftApp::place_bytes`]): Free Transform starts
    /// on its layer when it lands ([`placed`]); further dropped files wait for it.
    pub(crate) placing: Option<JobId>,
    /// Hidden helper documents opening in the background ([`PhotocraftApp::open_hidden_owned`]):
    /// no tab, no card, nothing made active.
    pub(crate) hidden_opens: Vec<JobId>,
    /// Open jobs whose outcome someone waits for ([`JobsUi::track_open`]), and the outcomes of
    /// those that ended ([`JobsUi::take_open_outcomes`]).
    tracked: Vec<JobId>,
    outcomes: Vec<(JobId, OpenOutcome)>,
    /// An open whose document is in place but not drawn yet ([`landing`]).
    pub(crate) landing: Option<Landing>,
    /// What the canvas showed before this frame's finished jobs were applied (applying an open
    /// makes its document active): a member of a set lands behind it ([`queue_landed`]).
    pub(crate) shown_before: Shown,
}

/// How long an open's preview or card may stand in for its landed document's canvas (ms).
const LANDING_TIMEOUT_MS: f64 = 1000.0;

/// An open's document has landed: what stood in for it (its preview, the opening card, or both)
/// stays in the canvas area, as during the decode, until the canvas has drawn the view it shows
/// ([`crate::canvas::prewarm`]), so no frame shows a half-composited page and the card never
/// leaves before the page is there.
#[derive(Clone, Debug)]
pub(crate) struct Landing {
    doc: DocId,
    texture: Option<PreviewTexture>,
    /// The opening card's file name, and the open's job (the card keeps its height).
    card: Option<(String, Option<JobId>)>,
    /// The document shown before, which stays until this one is drawn (a cached reopen).
    previous: Option<DocId>,
    started_ms: f64,
}

impl Landing {
    fn new(doc: DocId, texture: Option<PreviewTexture>, card: Option<(String, Option<JobId>)>) -> Self {
        Self { doc, texture, card, previous: None, started_ms: crate::gpu_canvas::now_ms() }
    }
}

/// What the canvas area shows while an open lands ([`landing`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StandIn {
    /// Nothing landing: the document's canvas.
    Canvas,
    /// Its preview or the opening card was drawn.
    Drawn,
    /// The document at this index, shown before, is drawn instead.
    Previous(usize),
}

/// How a tracked open ended: the document and its import warnings, or why it didn't open.
pub type OpenOutcome = Result<(DocId, Vec<String>), String>;

impl JobsUi {
    /// Keep the outcome of the open job `job` for [`Self::take_open_outcomes`] (the embed API
    /// settles an `open` once its document is in place).
    pub fn track_open(&mut self, job: JobId) {
        self.tracked.push(job);
    }

    /// The outcomes of the tracked opens that ended since the last call.
    pub fn take_open_outcomes(&mut self) -> Vec<(JobId, OpenOutcome)> {
        std::mem::take(&mut self.outcomes)
    }

    fn ended(&mut self, job: JobId, outcome: OpenOutcome) {
        if let Some(i) = self.tracked.iter().position(|j| *j == job) {
            self.tracked.swap_remove(i);
            self.outcomes.push((job, outcome));
        }
    }
}

/// The document and warnings a finished open job reports (`{docId, warnings}`); held for a
/// prompt, it has none yet.
fn opened_of(v: &Value) -> OpenOutcome {
    let id = v.get("docId").and_then(Value::as_u64).map(DocId).ok_or("the document waits for the Color Settings or damage prompt")?;
    let warnings = v.get("warnings").and_then(Value::as_array).map(|a| a.iter().filter_map(|w| w.as_str().map(str::to_string)).collect()).unwrap_or_default();
    Ok((id, warnings))
}

/// A file encoded off this thread, for the platform writer (a download in the browser).
pub(crate) struct Produced {
    pub path: String,
    pub bytes: Vec<u8>,
    pub warnings: Vec<String>,
}

/// What [`produce_files`] reports once its files are written: each one's path, size and warnings.
pub(crate) type Written = Vec<(String, usize, Vec<String>)>;
type FilesDone = Box<dyn FnOnce(&mut PhotocraftApp, Written) -> Result<Value, String>>;

/// What the worker of [`produce_files`] leaves: the files, or what it wrote itself
/// ([`crate::Services::write_anywhere`]).
enum Made {
    Files(Vec<Produced>),
    Written(Written),
}

/// A background export ([`produce_files`]) still encoding or writing.
pub(crate) struct FilesJob {
    job: JobId,
    stats: SaveStats,
    made: Arc<wasm_sync::Mutex<Option<Made>>>,
    done: Option<FilesDone>,
    /// The same file was exported again: this one is dropped without a word.
    replaced: bool,
}

/// Held while an export is made and written: a chapter exported page by page has one page's pixels
/// in memory at a time, and of two exports of a file the newer lands last. Not in the browser: its
/// jobs share the worker pool, where waiting for a lock can stop the job that holds it.
static EXPORTING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Whether [`produce_files`] encodes in the background here (else callers keep their inline path
/// through [`crate::Services::export`]).
pub(crate) fn exports_in_background(app: &PhotocraftApp) -> bool {
    app.background_jobs || POOL_THREADS
}

/// Encode files in the background (a worker natively and in the browser threads build, inline in
/// the single-threaded build), with the job's progress and Esc to cancel, and write them there
/// ([`crate::Services::write_anywhere`]) or hand each to the platform writer on this thread
/// ([`crate::Services::write`]); then finish with `done`. Exports and compiles that used to encode
/// and write in one go on the UI thread go through here, so a big page or a slow disk never
/// freezes the window. Returns `done`'s result when it ran at once, else `{"job", "pending"}`.
pub(crate) fn produce_files(
    app: &mut PhotocraftApp,
    path: &str,
    command: &str,
    label: &str,
    work: impl FnOnce(&JobCtx) -> Result<Vec<Produced>, String> + Send + 'static,
    done: impl FnOnce(&mut PhotocraftApp, Written) -> Result<Value, String> + 'static,
) -> Result<Value, String> {
    let stats = SaveStats::of(app, path);
    // Background jobs off (tests, action playback): here and now, as before.
    if !app.background_jobs && !POOL_THREADS {
        let files = work(&JobCtx::default()).map(Made::Files);
        return finish_produced(app, &stats, files).and_then(|w| done(app, w));
    }
    let older: Vec<JobId> = app.jobs.files.iter_mut().filter(|f| f.stats.path == path).map(|f| (f.replaced = true, f.job).1).collect();
    for job in older {
        app.session.cancel_job(job);
    }
    let slot: Arc<wasm_sync::Mutex<Option<Made>>> = Arc::default();
    let (out, write) = (Arc::clone(&slot), app.services.write_anywhere.clone());
    let started = app.session.start_job(
        command,
        json!({}),
        label,
        false,
        move |ctx| {
            use photocraft_engine::EngineError;
            let cancelled = || ctx.check().is_err();
            let _alone = write.as_ref().map(|_| EXPORTING.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            if cancelled() {
                return Err(EngineError::Cancelled);
            }
            let files = work(ctx).map_err(|e| if cancelled() { EngineError::Cancelled } else { EngineError::Other(e) })?;
            let Some(write) = write else { return Ok(Made::Files(files)) };
            let mut written = Vec::with_capacity(files.len());
            for f in files {
                if cancelled() {
                    return Err(EngineError::Cancelled);
                }
                write(&f.path, &f.bytes).map_err(EngineError::Other)?;
                written.push((f.path, f.bytes.len(), f.warnings));
            }
            Ok(Made::Written(written))
        },
        move |_, made: Made| {
            let paths: Vec<&str> = match &made {
                Made::Files(files) => files.iter().map(|f| f.path.as_str()).collect(),
                Made::Written(files) => files.iter().map(|f| f.0.as_str()).collect(),
            };
            let v = json!({"files": paths});
            *out.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(made);
            Ok(v)
        },
    );
    let made = |slot: &wasm_sync::Mutex<Option<Made>>| slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take().unwrap_or(Made::Files(Vec::new()));
    match started.map_err(|e| e.to_string())? {
        Started::Done(_) => finish_produced(app, &stats, Ok(made(&slot))).and_then(|w| done(app, w)),
        Started::Job(job) => {
            app.jobs.files.push(FilesJob { job, stats, made: slot, done: Some(Box::new(done)), replaced: false });
            app.jobs.last_started = Some(job);
            app.ui.status.clear();
            app.ui.status_error = false;
            Ok(json!({"job": job.0, "pending": true}))
        }
    }
}

/// A background place ended: Free Transform on the placed layer, as a place does at once.
fn placed(app: &mut PhotocraftApp, ctx: &egui::Context, e: &JobEvent) -> bool {
    if app.jobs.placing != Some(e.id) {
        return false;
    }
    app.jobs.placing = None;
    app.sync_views();
    match &e.outcome {
        JobOutcome::Done(_) => {
            if let Err(err) = crate::transform_tool::begin_placed(app, ctx) {
                app.ui.status = err;
            }
        }
        JobOutcome::Failed(err) => app
            .failed(crate::i18n::fmt(tl!("Couldn't place {name}: {error}"), &[("name", e.label.strip_prefix("Placing ").unwrap_or(&e.label)), ("error", err)])),
        JobOutcome::Cancelled => {}
    }
    true
}

/// What the usage statistics get about a background export ([`crate::Services::file_saved`]).
pub(crate) struct SaveStats {
    path: String,
    size: (u32, u32),
    layers: usize,
    started: f64,
}

impl SaveStats {
    fn of(app: &PhotocraftApp, path: &str) -> Self {
        let (size, layers) = app.session.active().map_or(((0, 0), 0), |st| ((st.doc.size.width, st.doc.size.height), st.doc.layer_count()));
        SaveStats { path: path.to_string(), size, layers, started: crate::gpu_canvas::now_ms() }
    }

    fn report(&self, app: &mut PhotocraftApp, path: &str, result: Result<(), &String>) {
        let ms = crate::gpu_canvas::now_ms() - self.started;
        if let Some(saved) = app.services.file_saved.as_mut() {
            saved(path, self.size, self.layers, result, ms);
        }
    }
}

/// Writes what a background export produced, unless its worker did (or reports why it failed),
/// and counts it.
fn finish_produced(app: &mut PhotocraftApp, stats: &SaveStats, made: Result<Made, String>) -> Result<Written, String> {
    let r = match made {
        Ok(Made::Files(files)) => write_produced(app, files),
        Ok(Made::Written(written)) => Ok(written),
        Err(e) => Err(e),
    };
    match &r {
        Ok(written) => written.iter().for_each(|(p, ..)| stats.report(app, p, Ok(()))),
        Err(e) => stats.report(app, &stats.path, Err(e)),
    }
    r
}

fn write_produced(app: &mut PhotocraftApp, files: Vec<Produced>) -> Result<Written, String> {
    let mut written = Vec::with_capacity(files.len());
    for f in files {
        let write = app.services.write.as_mut().ok_or("no writer configured")?;
        write(&f.path, &f.bytes)?;
        written.push((f.path, f.bytes.len(), f.warnings));
    }
    Ok(written)
}

/// A [`produce_files`] job ended: write its files and finish, or report why not, without closing
/// the window over an error. True when the event was one.
fn on_files_event(app: &mut PhotocraftApp, e: &JobEvent) -> bool {
    let Some(at) = app.jobs.files.iter().position(|f| f.job == e.id) else { return false };
    let mut f = app.jobs.files.remove(at);
    match &e.outcome {
        JobOutcome::Done(_) => {
            let made = f.made.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take().unwrap_or(Made::Files(Vec::new()));
            let r = finish_produced(app, &f.stats, Ok(made)).and_then(|w| f.done.take().map_or(Ok(Value::Null), |done| done(app, w)));
            if let Err(err) = r {
                app.jobs.close_after_saves = false;
                notices::error(app, err);
            }
        }
        JobOutcome::Failed(err) => {
            app.jobs.close_after_saves = false;
            f.stats.report(app, &f.stats.path, Err(err));
            notices::error(app, format!("{}: {err}", e.label));
        }
        JobOutcome::Cancelled if f.replaced => {}
        JobOutcome::Cancelled => {
            app.jobs.close_after_saves = false;
            app.ui.status = crate::i18n::fmt(tl!("Cancelled {label}"), &[("label", &e.label)]);
            app.ui.status_error = false;
        }
    }
    true
}

/// Run command `id`: in the background when background jobs are on and the command is a job
/// (the result is then `{"job": id, "pending": true}` and the edit lands when [`tick`] applies
/// it), else synchronously like [`photocraft_engine::Session::execute`].
pub fn run(app: &mut PhotocraftApp, id: &str, params: Value) -> Result<Value, String> {
    // AI runs show the progress card (`ai_progress`): remember what ran, follow its job.
    let ai = crate::ai_progress::is_ai(id, &params).then(|| params.clone());
    // Finding the text has no card, and is an AI run all the same: a crash during it says so.
    let ai_stage = ai.is_some() || crate::telemetry::is_ai_job(id);
    if ai_stage {
        crate::telemetry::set_stage(crate::telemetry::Stage::Ai);
    }
    if let Some(p) = &ai {
        crate::ai_progress::note_start(app, id, p);
    }
    let r = run_inner(app, id, params);
    // Over already, unless it became a job (`telemetry::leave_ai_stage` when that ends).
    if ai_stage && !r.as_ref().is_ok_and(|v| v.get("job").is_some()) {
        crate::telemetry::leave_stage(crate::telemetry::Stage::Ai);
    }
    if let (Some(p), Ok(v)) = (&ai, &r)
        && let Some(job) = v.get("job").and_then(Value::as_u64)
    {
        crate::ai_progress::started(app, id, p, JobId(job));
    }
    r
}

fn run_inner(app: &mut PhotocraftApp, id: &str, params: Value) -> Result<Value, String> {
    if !app.background_jobs && !(POOL_THREADS && POOL_COMMANDS.contains(&id)) {
        return app.session.execute(id, params).map_err(|e| e.to_string());
    }
    match app.session.start(id, params).map_err(|e| e.to_string())? {
        Started::Done(v) => Ok(v),
        Started::Job(job) => {
            app.jobs.last_started = Some(job);
            // The status bar's progress readout names the job; clear any old message.
            app.ui.status.clear();
            app.ui.status_error = false;
            Ok(json!({"job": job.0, "pending": true}))
        }
    }
}

/// The commands of a click, a key, a stroke's release or a frame's commit whose pixel work is a
/// job, so that no frame is held by it (a Paint Bucket click on a page was 80 ms to 1.9 s of
/// `cmd.run` on the window's thread, a crop up to 760 ms, a Healing Brush release 325 ms). They
/// land in the order the user did things ([`land_first`]).
pub(crate) const LAND_FIRST: [&str; 6] = ["paint.bucket", "edit.fill", "select.magicWand", "image.crop", "paint.healingBrush", "paint.spotHealing"];

/// Command `id` (`None`: a press of a tool) is about to act on the active document while the job
/// of a click ([`LAND_FIRST`]) is still running on it: the click comes first, as the user did
/// things, waiting for the rest of it. The engine would refuse the command otherwise, and a second
/// Paint Bucket click a moment after the first would be lost. Any other job keeps its document
/// busy, as before.
pub(crate) fn land_first(app: &mut PhotocraftApp, id: Option<&str>) {
    let job = match id {
        Some(id) => app.session.job_in_the_way(id),
        None => app.session.active_job(),
    };
    let Some(job) = job.filter(|j| LAND_FIRST.contains(&j.command.as_str())) else { return };
    let _s = crate::perf_span::span("jobs.land_first");
    // (How it ended reaches `on_event` with the next frame's events.)
    let _ = app.session.wait_job(job.id);
}

/// The browser threads build runs these as background jobs on its Web Worker pool even without
/// [`PhotocraftApp::background_jobs`] (the browser's default): the seconds-long fills and graph
/// cuts at pen-up would otherwise hold the page's main thread. Their results are the same.
const POOL_COMMANDS: [&str; 6] = [
    "paint.spotHealing",
    "select.quick",
    "paint.remove",
    photocraft_engine::ai_inpaint_cmds::ID,
    photocraft_engine::remove_ai_cmds::ID,
    photocraft_engine::bubble_text_cmds::ID,
];
/// Runs `f` on the browser threads build's worker pool (callers check [`POOL_THREADS`]); here
/// in the other builds.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn on_pool(f: impl FnOnce() + Send + 'static) {
    #[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
    rayon::spawn(f);
    #[cfg(not(all(target_arch = "wasm32", target_feature = "atomics")))]
    f();
}

pub(crate) const POOL_THREADS: bool = cfg!(all(target_arch = "wasm32", target_feature = "atomics"));

/// Whether work the UI only needs eventually (a panel's image, TypeR's page) can go to another
/// thread: the browser threads build's worker pool, or a native thread. Not in tests, which read
/// the result the frame they ask for it.
pub(crate) const OFF_THREAD: bool = POOL_THREADS || cfg!(all(not(target_arch = "wasm32"), not(test)));

/// Runs `f` on another thread where [`OFF_THREAD`] (here, without one).
pub(crate) fn off_thread(f: impl FnOnce() + Send + 'static) {
    #[cfg(not(target_arch = "wasm32"))]
    rayon::spawn(f);
    #[cfg(target_arch = "wasm32")]
    on_pool(f);
}

/// Open a file in the background: a tab appears at once and shows the progress; the document
/// replaces it when decoded. `path` is remembered for File › Save and Open Recent.
pub fn start_open(app: &mut PhotocraftApp, name: &str, path: Option<String>, source: OpenSource) -> Result<(), String> {
    start_open_inner(app, name, path, source, false)
}

/// [`start_open`] for deep EXRs: the document keeps its depth data (a deep layer).
pub fn start_open_deep(app: &mut PhotocraftApp, name: &str, path: Option<String>, source: OpenSource) -> Result<(), String> {
    start_open_inner(app, name, path, source, true)
}

fn start_open_inner(app: &mut PhotocraftApp, name: &str, path: Option<String>, source: OpenSource, deep: bool) -> Result<(), String> {
    let name = &app.open_name(name);
    let preview: photocraft_engine::jobs::PreviewSlot = Arc::default();
    let bytes = match &source {
        OpenSource::Bytes(b) => b.len(),
        OpenSource::Path(_) => 0,
    };
    // Until the job ends (`record_background_open`), or `finish_open` takes over.
    crate::telemetry::set_stage(crate::telemetry::Stage::Decoding);
    let started = if deep { app.session.start_open_deep(name, source) } else { app.session.start_open_with_preview(name, source, Arc::clone(&preview)) };
    match started.map_err(|e| e.to_string())? {
        // Inline (wasm): finish now, like a background open that ended at once.
        Started::Done(v) => finish_open(app, name, path.as_deref(), &v, None),
        Started::Job(job) => {
            app.jobs.opens.push(OpenTab {
                job,
                name: name.to_string(),
                path,
                slot: None,
                order: None,
                preview: (!deep).then_some(preview),
                texture: None,
                quiet: false,
                bytes,
                reserve: 0,
            });
            app.jobs.focus = Some(job);
            app.ui.chrome.home = None;
            app.ui.status = crate::i18n::fmt(tl!("Opening {name}…"), &[("name", name)]);
            app.ui.status_error = false;
            Ok(())
        }
    }
}

/// A file waiting for its turn on a small device ([`pump_opens`]).
pub(crate) struct QueuedOpen {
    pub(crate) name: String,
    pub(crate) bytes: Vec<u8>,
    pub(crate) order: OpenOrder,
}

/// A set of files the picker hands over as it reads them ([`PhotocraftApp::open_arriving`]).
pub(crate) struct ArrivingSet {
    files: crate::file_dialog::Arriving,
    batch: u64,
    /// Each file's place in the set (name order), by its index in the picker's answer.
    seqs: Vec<usize>,
    /// Whether each file has been handed over.
    arrived: Vec<bool>,
}

impl ArrivingSet {
    pub(crate) fn new(files: crate::file_dialog::Arriving, batch: u64, seqs: Vec<usize>) -> Self {
        let arrived = vec![false; seqs.len()];
        Self { files, batch, seqs, arrived }
    }

    /// The names of the files not handed over yet, in name order.
    fn waiting(&self) -> Vec<String> {
        let mut left: Vec<(usize, &String)> =
            self.files.names.iter().zip(&self.seqs).zip(&self.arrived).filter(|(_, arrived)| !**arrived).map(|((name, seq), _)| (*seq, name)).collect();
        left.sort_unstable();
        left.into_iter().map(|(_, name)| name.clone()).collect()
    }
}

/// Files of the sets being read that haven't arrived yet.
fn arriving_count(jobs: &JobsUi) -> usize {
    jobs.arriving.iter().map(|a| a.arrived.iter().filter(|x| !**x).count()).sum()
}

/// Every frame: the files of a picked set read since the last frame open (or join the queue on a
/// small device), in the set's order. Opening at once on this thread (no background jobs, no
/// queue) takes one a frame, so a set never holds the page for more than a file's decode.
pub(crate) fn take_arrived(app: &mut PhotocraftApp) {
    if app.jobs.arriving.is_empty() {
        return;
    }
    let one_a_frame = !app.background_jobs && app.jobs.open_budget.is_none();
    let mut i = 0;
    while i < app.jobs.arriving.len() {
        let set = &app.jobs.arriving[i];
        let (got, more) = if one_a_frame {
            let (file, more) = set.files.take_one();
            (file.into_iter().collect(), more)
        } else {
            set.files.take()
        };
        let (batch, files) = (set.batch, set.files.clone());
        for (index, bytes) in got {
            let (Some(name), Some(seq)) = (files.names.get(index), app.jobs.arriving[i].seqs.get(index).copied()) else { continue };
            if let Some(arrived) = app.jobs.arriving[i].arrived.get_mut(index) {
                *arrived = true;
            }
            app.open_member(name.clone(), bytes, OpenOrder { batch, seq });
        }
        let set = &app.jobs.arriving[i];
        let done = set.arrived.iter().all(|a| *a);
        if done || !more {
            // A reader that stopped early: what it never handed over is said, not lost silently.
            let unread = if done { Vec::new() } else { set.waiting() };
            app.jobs.arriving.remove(i);
            for name in unread {
                app.open_failed(&name, tl!("the file could not be read"));
            }
        } else {
            i += 1;
        }
        if one_a_frame {
            break;
        }
    }
    end_batch(&mut app.jobs);
}

/// Bytes the pixels of a file's first layer take, from its header (`None`: its format doesn't say
/// without decoding it).
fn estimated_pixel_bytes(bytes: &[u8]) -> Option<u64> {
    let (w, h) = if photocraft_io::is_psd(bytes) {
        let be = |at: usize| bytes.get(at..at + 4).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_be_bytes);
        (be(18)?, be(14)?)
    } else {
        photocraft_codecs::probe_size(bytes).ok()?
    };
    u64::from(w).checked_mul(u64::from(h))?.checked_mul(4)
}

/// Whether a file of `estimate` pixel bytes may open with `used` already open under `budget`: the
/// first document always may, whatever its size (it has its own notice).
fn fits_budget(used: u64, estimate: Option<u64>, budget: u64, first: bool) -> bool {
    first || used.saturating_add(estimate.unwrap_or(0)) <= budget
}

/// Memory a file's decode may hold while it runs: the file, the decoded image and the document's
/// copy of it.
fn decode_reserve(bytes: &[u8], estimate: Option<u64>) -> u64 {
    (bytes.len() as u64).saturating_add(estimate.unwrap_or(0).saturating_mul(2))
}

/// On a small device the waiting files of a set open in order, [`JobsUi::open_parallel`] decodes at
/// a time on the workers and only while what they may hold fits [`JobsUi::open_budget`] with what is
/// open: a set of big pages neither piles up in memory nor holds the page. Files past the budget stay
/// closed and a notice says which.
pub(crate) fn pump_opens(app: &mut PhotocraftApp) {
    loop {
        if app.jobs.queued.is_empty() {
            // The set is over once nothing of it is opening or still being read.
            if app.jobs.queue_started > 0 && app.jobs.opens.is_empty() && app.jobs.arriving.is_empty() {
                finish_queue(app);
            }
            return;
        }
        if app.jobs.landing.is_some() || app.jobs.opens.len() >= app.jobs.open_parallel.max(1) {
            return;
        }
        let Some(next) = app.jobs.queued.front() else { return };
        let estimate = estimated_pixel_bytes(&next.bytes);
        let reserve = decode_reserve(&next.bytes, estimate);
        let used = app.session.pixel_bytes() as u64;
        let empty = app.session.visible_count() == 0;
        if let Some(budget) = app.jobs.open_budget {
            let decoding: u64 = app.jobs.opens.iter().map(|o| o.reserve).sum();
            if !app.jobs.opens.is_empty() && used.saturating_add(decoding).saturating_add(reserve) > budget {
                // The decodes running give memory back as they land: wait for them.
                return;
            }
            if app.jobs.opens.is_empty() && !fits_budget(used, estimate, budget, empty) {
                refuse_rest(app);
                return;
            }
        }
        let Some(next) = app.jobs.queued.pop_front() else { return };
        app.jobs.queue_started += 1;
        let total = app.jobs.queue_started + app.jobs.queued.len() + arriving_count(&app.jobs);
        let (seq, started, documents, pending) = (next.order.seq, app.jobs.queue_started, app.session.documents().len(), app.jobs.opens.len());
        let name = next.name.clone();
        let before = shown(app);
        match app.open_owned(&next.name, next.bytes) {
            Ok(_) => match app.jobs.opens.get_mut(pending) {
                Some(tab) => {
                    tab.order = Some(OpenOrder { batch: next.order.batch, seq });
                    tab.reserve = reserve;
                }
                None if app.session.documents().len() > documents => {
                    opened_in_order(&mut app.jobs, next.order);
                    queue_landed(app, seq, before);
                }
                None => {}
            },
            Err(e) => app.open_failed(&name, &e),
        }
        let in_background = app.jobs.opens.len() > pending;
        if in_background {
            if app.jobs.queue_first.is_some() {
                // The first page stays on screen: the tab strip shows this one opening.
                app.jobs.focus = None;
            }
            if total > 1 {
                app.ui.status = crate::i18n::fmt(tl!("Opening {name} ({n} of {total})…"), &[("name", &name), ("n", &started.to_string()), ("total", &total.to_string())]);
            }
        }
        end_batch(&mut app.jobs);
        if !in_background {
            // Opened on this thread: the next one waits for the next frame.
            return;
        }
    }
}

/// The next waiting file doesn't fit with what is open: it and every file after it (those still
/// being read too) stay closed, and a notice names them.
fn refuse_rest(app: &mut PhotocraftApp) {
    let mut left: Vec<String> = app.jobs.queued.drain(..).map(|q| q.name).collect();
    // Dropping a set being read stops its reading.
    for set in std::mem::take(&mut app.jobs.arriving) {
        left.extend(set.waiting());
    }
    let total = app.jobs.queue_started + left.len();
    let opened = app.jobs.queue_started;
    let title = crate::i18n::fmt(tl!("Opened {opened} of {total}: not enough memory for the rest"), &[("opened", &opened.to_string()), ("total", &total.to_string())]);
    let mut lines = vec![tl!("This device could close the page with more open. Close some documents, then open these again:").to_string()];
    lines.extend(left);
    notices::post(app, title, lines, true, None);
    finish_queue(app);
}

/// What the canvas showed before a member of a set landed ([`queue_landed`]).
#[derive(Clone, Copy, Default)]
pub(crate) struct Shown {
    doc: Option<DocId>,
    /// An opening file's card (the set's first, still opening).
    card: bool,
}

/// What the canvas shows now.
pub(crate) fn shown(app: &PhotocraftApp) -> Shown {
    Shown { doc: app.session.active().map(|st| st.doc.id), card: app.jobs.focus.is_some() }
}

/// A member of a set landed (now the active document): the set's first document (in its order)
/// shows, and later members open in their tabs behind what is shown, so each page isn't drawn and
/// uploaded as it arrives and a page the user went to stays. Decodes side by side can land out of
/// order: an earlier member landing later takes the first's place.
pub(crate) fn queue_landed(app: &mut PhotocraftApp, seq: usize, before: Shown) {
    let Some(landed) = app.session.active().map(|st| st.doc.id) else { return };
    let first = app.jobs.queue_first;
    let show = match first {
        Some((_, at)) if at < seq => before.doc.unwrap_or(landed),
        _ => {
            app.jobs.queue_first = Some((landed, seq));
            // The first page takes over from its card or from the set's page shown so far, not
            // from a page the user went to.
            let earlier = first.map(|(doc, _)| doc);
            if before.card || before.doc.is_none() || before.doc == earlier { landed } else { before.doc.unwrap_or(landed) }
        }
    };
    if show != landed
        && let Some(i) = app.session.documents().iter().position(|st| st.doc.id == show)
    {
        app.session.set_active(i);
        app.sync_views();
    }
}

fn finish_queue(app: &mut PhotocraftApp) {
    app.jobs.queue_started = 0;
    app.jobs.queue_first = None;
    end_batch(&mut app.jobs);
}

/// The files of the set `batch` waiting or still being read stay closed (a set being read stops
/// its reading once dropped).
fn drop_set(jobs: &mut JobsUi, batch: u64) {
    jobs.queued.retain(|q| q.order.batch != batch);
    jobs.arriving.retain(|a| a.batch != batch);
}

/// Start a set of files opened together: the `batch` of their [`OpenOrder`]s. Its tabs follow the
/// documents and opens already there. Call [`end_batch`] once every member has been started.
pub(crate) fn begin_batch(app: &mut PhotocraftApp) -> u64 {
    let id = app.jobs.next_batch;
    app.jobs.next_batch = app.jobs.next_batch.wrapping_add(1);
    let base = app.session.visible_count() + app.jobs.opens.len();
    app.jobs.batches.push(OpenBatch { id, base, opened: Vec::new() });
    id
}

/// A member of a set opened at once (not in the background): its document is in place at the
/// end, so later members go after it.
pub(crate) fn opened_in_order(jobs: &mut JobsUi, order: OpenOrder) {
    if let Some(batch) = jobs.batches.iter_mut().find(|b| b.id == order.batch) {
        batch.opened.push(order.seq);
    }
}

/// Every member of the set has been started: forget it unless some are still opening.
pub(crate) fn end_batch(jobs: &mut JobsUi) {
    let (opens, queued, arriving) = (&jobs.opens, &jobs.queued, &jobs.arriving);
    jobs.batches.retain(|b| {
        opens.iter().any(|o| o.order.is_some_and(|x| x.batch == b.id)) || queued.iter().any(|q| q.order.batch == b.id) || arriving.iter().any(|a| a.batch == b.id)
    });
    if jobs.batches.is_empty() {
        // The next set shows its own first page.
        jobs.queue_first = None;
    }
}

/// The tab position for a member of a set that just opened: after the members before it that
/// have opened, so the set reads in order whichever order the opens finish in.
fn batch_slot(jobs: &mut JobsUi, order: OpenOrder) -> Option<usize> {
    let batch = jobs.batches.iter_mut().find(|b| b.id == order.batch)?;
    let slot = batch.base + batch.opened.iter().filter(|s| **s < order.seq).count();
    batch.opened.push(order.seq);
    Some(slot)
}

/// A background open's result (`{document, warnings, color}`) for `tab`, already taken out of
/// [`JobsUi::opens`]: the document goes to the tab's slot, or to its place in its set.
pub(crate) fn finish_open_tab(app: &mut PhotocraftApp, tab: &OpenTab, v: &Value) -> Result<(), String> {
    let slot = tab.slot.or_else(|| tab.order.and_then(|o| batch_slot(&mut app.jobs, o)));
    let r = finish_open(app, &tab.name, tab.path.as_deref(), v, slot);
    if let Some(order) = tab.order
        && r.is_ok()
    {
        queue_landed(app, order.seq, app.jobs.shown_before);
        // Another job applied in the same frame lands behind what shows now.
        app.jobs.shown_before = shown(app);
    }
    end_batch(&mut app.jobs);
    r
}

/// Save the active document to `path` in the background: `save` encodes and writes it on a
/// worker while the window keeps drawing and shows the progress dialog. The document is locked
/// until the job ends, which [`tick`] records like a synchronous save. `Ok(None)`: started;
/// `Ok(Some(..))`: it ran inline (wasm) and is already recorded.
pub fn start_save(
    app: &mut PhotocraftApp,
    path: String,
    settings: ExportSettings,
    copy: bool,
    save: SaveFileFn,
    automation: bool,
) -> Result<Option<(String, Vec<String>)>, String> {
    let st = app.session.active().ok_or("no document")?;
    if let Some(j) = app.session.job_on(st.doc.id) {
        // The engine's wording for a command refused while a job runs.
        return Err(format!("“{}” is still running on this document; wait for it to finish or cancel it (Esc)", j.label));
    }
    crate::app::ensure_memory_to_save(&st.doc, &path)?;
    let name = crate::file_open::display_name(&path);
    // One writer per file: an older snapshot must not land after a newer one.
    if app.jobs.saves.iter().any(|s| s.path == path) {
        return Err(crate::i18n::fmt(tl!("A save to {name} is still running; try again when it finishes"), &[("name", &name)]));
    }
    let (snapshot, doc, revision) = (Arc::clone(&st.doc), st.doc.id, st.revision);
    if let Some(starts) = &app.services.save_starts {
        starts(&path);
    }
    let label = crate::i18n::fmt(tl!("Saving {name}"), &[("name", &name)]);
    let target = path.clone();
    let result_path = path.clone();
    let state = Arc::new(SaveState::default());
    let worker = Arc::clone(&state);
    let (expected, stamp) = (app.expected_stamp.take(), app.services.file_stamp.clone());
    // On a worker in the browser threads build too: a big PSD takes seconds to encode, and the
    // page must keep drawing (and show the save's progress) meanwhile.
    let started = app.session.start_job_in_worker(
        SAVE_JOB,
        json!({"path": path}),
        &label,
        true,
        move |ctx| {
            let _done = WorkerDone(Arc::clone(&worker));
            let ctl = SaveCtl { job: ctx.clone(), state: worker };
            let look = || stamp.as_ref().and_then(|stamp| stamp(&target));
            if let Some(then) = expected
                && look().is_some_and(|now| now != then)
            {
                return Err(photocraft_engine::EngineError::Other(crate::disk_change_prompt::CHANGED.into()));
            }
            let warnings = save(&snapshot, &target, &settings, &ctl)
                .map_err(|e| if ctl.check().is_err() { photocraft_engine::EngineError::Cancelled } else { photocraft_engine::EngineError::Other(e) })?;
            *ctl.state.stamp.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = look();
            Ok(warnings)
        },
        move |_, warnings: Vec<String>| Ok(json!({"path": result_path, "warnings": warnings})),
    );
    match started.map_err(|e| e.to_string())? {
        Started::Done(v) => {
            let warnings = warnings_of(&v);
            if automation {
                app.saved_automation(doc, revision, &path, &warnings, copy);
            } else {
                app.saved(doc, revision, &path, &warnings, copy);
            }
            Ok(Some((path, warnings)))
        }
        Started::Job(job) => {
            // Preferences › File Handling › Save in Background, read when the save starts.
            let foreground = !app.session.prefs().file_handling.save_in_background;
            app.jobs.saves.push(SaveJob { job, doc, revision, path, copy, automation, state, ended: false, foreground });
            // Control and MCP requests wait on it, as for other jobs.
            app.jobs.last_started = Some(job);
            // The status bar's progress readout names the save; clear any old message.
            app.ui.status.clear();
            app.ui.status_error = false;
            Ok(None)
        }
    }
}

fn warnings_of(v: &Value) -> Vec<String> {
    v.get("warnings").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default()
}

/// A background save ended: record it, or report why not. The close prompt waiting on it moves
/// on, or asks again.
fn finish_save(app: &mut PhotocraftApp, ctx: &egui::Context, save: SaveJob, label: &str, outcome: JobOutcome) {
    match outcome {
        JobOutcome::Done(v) => {
            // A browser download is only a request the user can cancel: the document stays unsaved
            // at the revision it was last confirmed saved at (#4962).
            let previous = app.session.documents().iter().find(|st| st.doc.id == save.doc).map_or(save.revision, |st| st.saved_revision);
            let revision = crate::saved_revision_after_write(app.write_confirmed(&save.path), save.revision, previous);
            app.written_stamp = save.state.stamp.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take().map(|now| (save.path.clone(), now));
            if save.automation {
                app.saved_automation(save.doc, revision, &save.path, &warnings_of(&v), save.copy);
            } else {
                app.saved(save.doc, revision, &save.path, &warnings_of(&v), save.copy);
            }
            if !save.copy {
                app.document_written(save.doc, &save.path, save.revision);
            }
            if !save.copy {
                crate::discard_ui::saved_document(app, ctx, save.doc);
            }
        }
        JobOutcome::Failed(err) if err == crate::disk_change_prompt::CHANGED => {
            app.flat_copy_saves.remove(&(save.doc, save.path.clone()));
            app.jobs.close_after_saves = false;
            // Replace records the save again.
            app.session.journal.pop_if(|step| step.0 == SAVE_JOB);
            crate::disk_change_prompt::open(app, save.doc, &save.path, false, crate::FormatChoices::default());
        }
        JobOutcome::Failed(err) => {
            crate::save_all::failed(app, save.doc, &err);
            app.flat_copy_saves.remove(&(save.doc, save.path));
            // Don't close the window over the error.
            app.jobs.close_after_saves = false;
            notices::error(app, crate::i18n::fmt(tl!("Save failed: {error}"), &[("error", &err)]));
        }
        JobOutcome::Cancelled => {
            crate::save_all::cancelled(app, save.doc);
            app.flat_copy_saves.remove(&(save.doc, save.path));
            app.jobs.close_after_saves = false;
            app.ui.status = crate::i18n::fmt(tl!("Cancelled {label}"), &[("label", label)]);
            app.ui.status_error = false;
        }
    }
    close_after_saves(app, ctx);
}

/// Forget saves whose job ended and whose worker has returned; repeat a held window close once
/// no save worker or export is left.
fn close_after_saves(app: &mut PhotocraftApp, ctx: &egui::Context) {
    app.jobs.saves.retain(|s| !(s.ended && s.state.finished()));
    if !app.saving() && !app.exporting() && !app.printing() && std::mem::take(&mut app.jobs.close_after_saves) {
        crate::hosted::send(ctx, egui::ViewportCommand::Close);
    }
}

/// Per frame: apply finished jobs and react to them; keep frames coming while jobs run; Esc
/// cancels the job in view.
pub fn tick(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let ended = tick_events(app, ctx);
    // In a host app's window the host API reports them (it can't poll the session for them).
    if crate::hosted::active() {
        app.jobs.hosted_ended.extend(ended);
    }
}

/// [`tick`], returning the jobs that ended this frame: the embedded canvas (`embed.rs`) hands
/// them on to its host, which can't poll the session for them itself (they're taken here).
pub(crate) fn tick_events(app: &mut PhotocraftApp, ctx: &egui::Context) -> Vec<JobEvent> {
    {
        let _s = crate::perf_span::span("history.cache");
        app.session.poll_history_cache();
    }
    if let Some(message) = app.session.take_history_cache_notice() {
        app.ui.status = message;
        app.ui.status_error = true;
    }
    if app.session.history_cache_busy() {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
    // Jobs done a step at a time on this thread (opening a PSD in the single-threaded browser
    // build): a few milliseconds of them per frame.
    if app.session.has_stepped_jobs() {
        let _s = crate::perf_span::span("jobs.step");
        let now = crate::telemetry::now_ms();
        let until = now + step_budget(&mut app.jobs, now);
        app.session.step_jobs(&|| crate::telemetry::now_ms() < until);
        app.jobs.stepped = Some((now, crate::telemetry::now_ms() - now));
    } else {
        app.jobs.stepped = None;
    }
    app.jobs.shown_before = shown(app);
    let events = {
        let _s = crate::perf_span::span("jobs.apply");
        app.session.poll_jobs()
    };
    for e in events.iter().cloned() {
        let _s = crate::perf_span::span("jobs.event");
        on_event(app, ctx, e);
    }
    crate::tools::bubble_text_ui::tick(app);
    // A focused open tab that ended (or was cancelled elsewhere) gives way to the documents.
    if app.jobs.focus.is_some_and(|j| !app.jobs.opens.iter().any(|o| o.job == j)) {
        app.jobs.focus = app.jobs.opens.last().map(|o| o.job);
    }
    close_after_saves(app, ctx);
    if app.saving() || app.printing() {
        // Keep checking on a cancelled save's worker until it returns.
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
    if !keep_polling(app, ctx) {
        return events;
    }
    if let Some(job) = job_in_view(app)
        && !ctx.text_edit_focused()
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        cancel(app, job.id);
    }
    events
}

/// Keep the event loop awake while a background document job exists.
///
/// Jobs can be started by a menu or dialog while the current frame is being drawn, after
/// [`tick`] has already run. Calling this from the shell after drawing avoids leaving such a job
/// unapplied on an otherwise idle event loop (notably Wayland): its document would remain locked,
/// making Undo and Redo appear unavailable.
pub fn keep_polling(app: &PhotocraftApp, ctx: &egui::Context) -> bool {
    if !app.session.has_jobs() {
        return false;
    }
    // Animate progress and poll for results at display rate; the UI thread only draws.
    ctx.request_repaint_after(std::time::Duration::from_millis(16));
    true
}

/// The save the app is waiting on, while it runs: one started with Preferences › File Handling ›
/// Save in Background off (#6207). Like Photoshop's foreground save it blocks the app: the modal
/// progress dialog shows at once ([`dialog`]) and no shortcut or tool reaches the documents
/// until the file is written; anything after it (a close prompt, quitting) waits for it.
pub fn foreground_save(app: &PhotocraftApp) -> Option<JobInfo> {
    app.jobs.saves.iter().filter(|s| s.foreground && !s.ended).find_map(|s| app.session.job(s.job))
}

/// The job the user is looking at: a foreground save, the open tab in view, the active
/// document's job, or (for the status bar) the newest running job.
pub fn job_in_view(app: &PhotocraftApp) -> Option<JobInfo> {
    if let Some(j) = foreground_save(app) {
        return Some(j);
    }
    if let Some(j) = app.jobs.focus.and_then(|j| app.session.job(j)) {
        return Some(j);
    }
    app.session.active_job().or_else(|| app.session.jobs().into_iter().filter(|j| !crate::page_sleep::silent(&j.command)).next_back())
}

/// Cancel job `id` (the status bar's ×, the dialog's Cancel, Esc, closing an opening tab).
pub fn cancel(app: &mut PhotocraftApp, id: JobId) -> bool {
    let label = app.session.job(id).map(|j| j.label);
    // A save that has started replacing the file runs to the end: cancelling it now would leave
    // the file written but the document marked unsaved.
    if let Some(save) = app.jobs.saves.iter().find(|s| s.job == id)
        && !save.state.try_cancel()
    {
        app.ui.status = crate::i18n::fmt(tl!("{label} is writing the file and can no longer be cancelled"), &[("label", label.as_deref().unwrap_or_default())]);
        app.ui.status_error = false;
        return false;
    }
    let cancelled = app.session.cancel_job(id);
    if cancelled {
        // The event (and its status text) arrives with the next poll; say so now as well.
        if let Some(l) = label {
            app.ui.status = crate::i18n::fmt(tl!("Cancelled {label}"), &[("label", &l)]);
            app.ui.status_error = false;
        }
    }
    cancelled
}

fn on_event(app: &mut PhotocraftApp, ctx: &egui::Context, e: JobEvent) {
    // Preferences ▸ General ▸ Beep When Done (off by default): a finished operation beeps, like
    // Photoshop's cue. Cancelling is the user's own action and stays silent.
    if matches!(e.outcome, JobOutcome::Done(_))
        && app.session.prefs().general.beep_when_done
        && let Some(beep) = app.services.beep
    {
        beep();
    }
    // Control requests waiting on this job.
    let reply = match &e.outcome {
        JobOutcome::Done(v) => json!({"ok": true, "result": v}),
        JobOutcome::Failed(err) => json!({"ok": false, "error": err}),
        JobOutcome::Cancelled => json!({"ok": false, "error": "cancelled"}),
    };
    app.jobs.waiters.retain(|(job, tx)| {
        if *job == e.id {
            let _ = tx.send(reply.clone());
            false
        } else {
            true
        }
    });
    // The code a command waited for is in (or failed to load): run (or drop) what waited.
    if crate::code_gate::on_event(app, ctx, &e) {
        return;
    }
    // A Free Transform commit's session ends with its job (then reported like any job).
    crate::transform_tool::on_job_event(app, &e);
    // So does a crop's: the view fits what it left, or the frame comes back.
    crate::crop_ui::on_job_event(app, &e);
    // A Healing Brush stroke's: its blend replaces the stroke the canvas showed, and says where
    // the next aligned stroke samples.
    crate::canvas::stroke_job_event(app, &e);
    crate::retouch_ui::on_job_event(app, &e);
    // An AI run's end: "Done" or its error on the progress card.
    let ai_error = crate::ai_progress::on_event(app, ctx, &e);
    if on_files_event(app, &e) {
        close_after_saves(app, ctx);
        return;
    }
    if crate::tools::bubble_text_ui::on_job_event(app, &e) {
        return;
    }
    if placed(app, ctx, &e) {
        return;
    }
    if crate::prefs_ui::on_recovery_event(app, &e) {
        return;
    }
    // Camera Raw's open-time re-develop and its final step.
    if crate::camera_raw_ui::on_redevelop_event(app, &e) {
        return;
    }
    if e.command == SAVE_JOB
        && let Some(i) = app.jobs.saves.iter().position(|s| s.job == e.id)
    {
        // A cancelled save's worker may still be running: keep it counted until it returns.
        let save = if app.jobs.saves[i].state.finished() {
            app.jobs.saves.remove(i)
        } else {
            app.jobs.saves[i].ended = true;
            app.jobs.saves[i].clone()
        };
        finish_save(app, ctx, save, &e.label, e.outcome);
        return;
    }
    if e.command == OPEN_JOB
        && let Some(i) = app.jobs.hidden_opens.iter().position(|j| *j == e.id)
    {
        app.jobs.hidden_opens.remove(i);
        let outcome = match e.outcome {
            JobOutcome::Done(v) => opened_of(&v).inspect(|(id, _)| app.hidden_opened(*id)),
            JobOutcome::Failed(err) => Err(err),
            JobOutcome::Cancelled => Err("the open was cancelled".into()),
        };
        app.jobs.ended(e.id, outcome);
        return;
    }
    if e.command == OPEN_JOB {
        let Some(i) = app.jobs.opens.iter().position(|o| o.job == e.id) else { return };
        let tab = app.jobs.opens.remove(i);
        record_background_open(app, &tab, &e);
        let outcome = match e.outcome {
            JobOutcome::Done(v) => match finish_open_tab(app, &tab, &v) {
                Ok(()) => {
                    let opened = opened_of(&v);
                    // The card (or a quiet open's preview) stays until the canvas is drawn. The
                    // single-document layout showed the card only with no page before it (else that
                    // page stayed).
                    if let Ok((doc, _)) = &opened {
                        // A later member of a set opening one at a time lands behind the first.
                        let shown = (!app.ui.view.single_document || app.session.visible_count() <= 1) && app.session.active().is_some_and(|st| st.doc.id == *doc);
                        let card = (!tab.quiet && shown).then(|| (tab.name.clone(), Some(tab.job)));
                        app.jobs.landing = (card.is_some() || tab.texture.is_some()).then(|| Landing::new(*doc, tab.texture.clone(), card));
                    }
                    opened
                }
                Err(err) => {
                    app.open_failed(&tab.name, &err);
                    Err(err)
                }
            },
            JobOutcome::Failed(err) => {
                app.open_failed(&tab.name, &err);
                Err(err)
            }
            JobOutcome::Cancelled => {
                // Esc on a set stops the set.
                if let Some(order) = tab.order {
                    drop_set(&mut app.jobs, order.batch);
                }
                app.ui.status = crate::i18n::fmt(tl!("Cancelled opening {name}"), &[("name", &tab.name)]);
                app.ui.status_error = false;
                Err("the open was cancelled".into())
            }
        };
        app.jobs.ended(e.id, outcome);
        end_batch(&mut app.jobs);
        return;
    }
    // Google Fonts downloads show on their rows and in their dialogs (see `fonts_ui`).
    if crate::fonts_ui::on_job(app, &e) {
        return;
    }
    crate::telemetry::leave_ai_stage(&e.command);
    // AI runs, with their model and where they ran.
    if crate::telemetry::is_active() {
        let doc_mp = app.session.active().map(|st| crate::telemetry::megapixels(st.doc.size.width, st.doc.size.height));
        match &e.outcome {
            JobOutcome::Done(v) => crate::telemetry::record_ai_job(&e.command, Some(v), doc_mp, e.elapsed_ms),
            JobOutcome::Failed(_) => crate::telemetry::record_ai_job(&e.command, None, doc_mp, e.elapsed_ms),
            JobOutcome::Cancelled => {}
        }
    }
    // Failed background jobs, and the notices of ones that succeeded anyway, count in the usage
    // statistics by class (never the message).
    match &e.outcome {
        JobOutcome::Failed(err) => {
            crate::telemetry::with(|r| r.error(&e.command, err));
        }
        JobOutcome::Done(v) => {
            job_notices(app, &e.command, v);
            crate::ai_gpu_guard::after_run(app, v);
        }
        JobOutcome::Cancelled => {}
    }
    if e.command == photocraft_engine::remove_ai_cmds::ID {
        crate::remove_ai_ui::run_ended(app, e.document, matches!(e.outcome, JobOutcome::Done(_)));
    }
    match e.outcome {
        JobOutcome::Done(v) if e.command == "brush.presets.importAbr" => {
            let n = v.get("count").and_then(Value::as_u64).unwrap_or(0);
            let group = v.get("group").and_then(Value::as_str).unwrap_or_default();
            app.ui.status = crate::i18n::fmt(
                &crate::i18n::trn(crate::i18n::current(), n, "Imported {n} brush from {group}", "Imported {n} brushes from {group}"),
                &[("group", group)],
            );
            app.ui.status_error = false;
            app.ui.panels.brush_settings = true;
            app.ui.brush_tab = 1;
        }
        JobOutcome::Done(v) if e.command == "lut.installPack" => crate::lut_library_ui::report(app, &v),
        JobOutcome::Done(v) if e.command == "file.automate.batch" => crate::dialogs::batch_status(app, &v),
        // As `retouch_ui::report_smart_result` says it when Quick Selection runs inline.
        JobOutcome::Done(v) if e.command == "select.quick" && v.get("changed").and_then(Value::as_bool) == Some(false) => {
            app.sync_views();
            app.ui.status = tl!("Quick Selection found nothing there").into();
            app.ui.status_error = false;
        }
        // The strokes fell on nothing (a blank layer over the page): no fill, no history step.
        JobOutcome::Done(v) if matches!(e.command.as_str(), photocraft_engine::remove_ai_cmds::ID | "paint.remove") && v.get("changed").and_then(Value::as_bool) == Some(false) => {
            app.sync_views();
            app.ui.status = tl!("This layer is empty here: choose the layer with the page").into();
            app.ui.status_error = false;
        }
        // The update download: its label says "Downloading", so the end says what happened instead.
        #[cfg(not(target_arch = "wasm32"))]
        outcome if e.command == crate::win_update::DOWNLOAD => crate::win_update::on_download_end(app, &e.label, outcome),
        JobOutcome::Done(ref result) if matches!(e.command.as_str(), "file.print" | "file.printOneCopy") => {
            app.sync_views();
            crate::file_ui::print_status(app, result);
        }
        JobOutcome::Done(_) => {
            app.sync_views();
            // Putting a page to sleep is silent (`page_sleep`).
            if !crate::page_sleep::silent(&e.command) {
                app.ui.status = localize_label(&e.label);
                app.ui.status_error = false;
            }
        }
        JobOutcome::Failed(err) if crate::ai_model_gate::on_job_failed(app, &e.command, &err) => {
            // The model gate asks to download it instead.
            crate::ai_progress::dismiss(app);
            app.sync_views()
        }
        JobOutcome::Failed(_) if ai_error => app.sync_views(),
        JobOutcome::Failed(err) => {
            if matches!(e.command.as_str(), "file.print" | "file.printOneCopy") {
                app.jobs.close_after_saves = false;
            }
            app.sync_views();
            notices::error(app, format!("{}: {err}", localize_label(&e.label)));
        }
        JobOutcome::Cancelled => {
            app.ui.status = crate::i18n::fmt(tl!("Cancelled {label}"), &[("label", &localize_label(&e.label))]);
            app.ui.status_error = false;
        }
    }
}

/// A finished job's `notices` ([`JobCtx::notice`]): each one on screen, and its cause's class in
/// the usage statistics.
fn job_notices(app: &mut PhotocraftApp, command: &str, v: &Value) {
    let Some(list) = v.get("notices").and_then(Value::as_array) else { return };
    for n in list {
        let field = |k: &str| n.get(k).and_then(Value::as_str).unwrap_or_default();
        let text = match field("class") {
            photocraft_engine::ai_cmds::GPU_FALLBACK_CLASS => tl!("GPU couldn't run this model; used the CPU instead").to_string(),
            photocraft_engine::ai_cmds::DIRECTML_FALLBACK_CLASS => tl!("DirectML couldn't run this model; used wgpu instead").to_string(),
            photocraft_engine::ai_cmds::CPU_FALLBACK_CLASS => tl!("No usable GPU for this model; ran on the CPU instead").to_string(),
            _ => crate::i18n::t(field("text")).to_string(),
        };
        if text.is_empty() {
            continue;
        }
        let cause = field("cause");
        if !cause.is_empty() {
            let kind = crate::telemetry::notice_error_kind(field("class"), cause);
            crate::telemetry::with(|r| r.error_of_kind(command, kind));
        }
        notices::post(app, text, Vec::new(), false, None);
    }
}

/// A background open ended: the usage statistics get its kind, size buckets and time (the file's
/// name only for its extension). Cancelled opens aren't reported.
fn record_background_open(app: &PhotocraftApp, tab: &OpenTab, e: &JobEvent) {
    crate::telemetry::leave_stage(crate::telemetry::Stage::Decoding);
    if !crate::telemetry::is_active() {
        return;
    }
    let stamped = || tab.path.as_deref().zip(app.services.file_stamp.as_ref()).and_then(|(path, stamp)| stamp(path)).map_or(0, |s| s.len as usize);
    let bytes = if tab.bytes > 0 { tab.bytes } else { stamped() };
    match &e.outcome {
        JobOutcome::Done(v) => {
            let doc = v.get("docId").and_then(Value::as_u64).and_then(|id| app.session.documents().iter().find(|st| st.doc.id.0 == id));
            let stats = doc.map(|st| (st.doc.size.width, st.doc.size.height, st.doc.layer_count()));
            crate::telemetry::record_doc_open_stats(&tab.name, bytes, Ok(stats), e.elapsed_ms);
        }
        JobOutcome::Failed(err) => crate::telemetry::record_doc_open_stats(&tab.name, bytes, Err(err), e.elapsed_ms),
        JobOutcome::Cancelled => {}
    }
}

/// What [`crate::PhotocraftApp::open_bytes`] does after decoding, for a background open's result
/// (`{document, docId, warnings, color}` or `{held, …}`).
fn finish_open(app: &mut PhotocraftApp, name: &str, path: Option<&str>, v: &Value, slot: Option<usize>) -> Result<(), String> {
    let _s = crate::perf_span::span("open.finish");
    let _stage = crate::telemetry::stage_scope(crate::telemetry::Stage::Opening);
    let warnings: Vec<String> =
        v.get("warnings").and_then(Value::as_array).map(|a| a.iter().filter_map(|w| w.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let held = |doc, read_only, question, policy_applied| crate::open_prompt::Held {
        doc,
        read_only,
        damage_pending: v.get("damaged").and_then(Value::as_bool).unwrap_or(false),
        name: name.to_string(),
        path: path.map(str::to_string),
        warnings: warnings.clone(),
        bytes: None,
        slot,
        question,
        policy_applied,
    };
    // Held back for the profile prompt (Ask When Opening).
    if let Some(id) = v.get("held").and_then(Value::as_u64) {
        let (doc, read_only) = app.session.take_held_open(id).ok_or("the open job's document is gone")?;
        crate::open_prompt::arrive(app, held(doc, read_only, v.get("color").filter(|q| !q.is_null()).cloned(), false));
        return Ok(());
    }
    // poll_jobs applies all ready jobs before the shell handles their events. An earlier
    // handler may have moved or closed tabs, so the apply-time index is no longer authority.
    let document = v.get("docId").and_then(Value::as_u64).map(DocId).ok_or("the open job returned no document identity")?;
    let index = app.session.documents().iter().position(|st| st.doc.id == document).ok_or("the open job's document is missing")?;
    // An earlier file is waiting on its prompt: this document waits after it, in order.
    if crate::open_prompt::waiting(app)
        && let Some(st) = app.session.close(index)
    {
        let read_only = st.source_read_only;
        let doc = Arc::try_unwrap(st.doc).unwrap_or_else(|d| (*d).clone());
        crate::open_prompt::arrive(app, held(doc, read_only, None, true));
        return Ok(());
    }
    if let Some(slot) = slot {
        let _ = app.run("document.move", json!({"document": index, "to": slot}));
    }
    after_open(app, document, name, path, &warnings, None)
}

/// What every open does for its admitted document: remember where it came from, say
/// so, show the import warnings (a raw opens in Camera Raw first, developed from `path` or
/// `bytes`) and fire the "Open Document" script events.
pub(crate) fn after_open(
    app: &mut PhotocraftApp,
    document: DocId,
    name: &str,
    path: Option<&str>,
    warnings: &[String],
    bytes: Option<&[u8]>,
) -> Result<(), String> {
    let index = app.session.documents().iter().position(|st| st.doc.id == document).ok_or("the opened document is missing")?;
    app.session.set_active(index);
    if let Some(p) = path {
        app.opened_from(p);
    }
    app.sync_views();
    // Fonts the document's type uses that aren't installed join the import warnings (#4559).
    let warnings = {
        let _s = crate::perf_span::span("open.missing_fonts");
        crate::file_open::with_missing_fonts(app, warnings.to_vec())
    };
    let warnings = warnings.as_slice();
    let opened = crate::i18n::fmt(tl!("Opened {name}"), &[("name", name)]);
    app.ui.status = opened.clone();
    app.ui.status_error = false;
    // Its font project (carried in its PSD, or named like a remembered page) becomes active.
    crate::font_projects_ui::after_open(app);
    // A raw opens in Camera Raw first; the dialog says how it was developed.
    if crate::camera_raw_ui::wants_open_dialog(app, warnings) {
        crate::camera_raw_ui::queue_open_dialog(app, document, name, path, bytes, warnings)?;
        notices::io_warnings(app, &opened, &crate::camera_raw_ui::without_develop_note(warnings));
    } else {
        notices::io_warnings(app, &opened, warnings);
        // A raw that opened without the dialog is developed by its sidecar / Camera Raw Defaults.
        if let Some(index) = app.session.active_index() {
            crate::camera_raw_ui::opened_without_dialog(app, index, name, path, warnings);
        }
    }
    {
        let _s = crate::perf_span::span("open.user_fonts");
        crate::user_fonts_ui::after_open(app);
    }
    // A page too large for a phone says so (and how to make it lighter).
    crate::memory_warning::after_open(app, document);
    // Script events bound to "Open Document".
    photocraft_engine::automate_cmds::document_opened(&mut app.session);
    app.sync_views();
    Ok(())
}

// ------------------------------------------------------------------------------------- drawing

/// A progress bar: `frac` of `rect` filled with the accent; `None` = indeterminate (a sliding
/// segment), for jobs that haven't reported progress yet.
pub fn bar(ui: &egui::Ui, rect: Rect, frac: Option<f32>, t: &Tokens) {
    let p = ui.painter();
    let r = rect.height() / 2.0;
    p.rect_filled(rect, r, t.field);
    p.rect_stroke(rect, r, Stroke::new(1.0, t.field_border), egui::StrokeKind::Inside);
    let fill = match frac {
        Some(f) => Rect::from_min_size(rect.min, vec2((rect.width() * f.clamp(0.0, 1.0)).max(rect.height()), rect.height())),
        None => {
            let time = ui.input(|i| i.time) as f32;
            let w = rect.width() * 0.3;
            let x = rect.left() + ((time * 0.8).fract() * (rect.width() + w)) - w;
            Rect::from_min_max(egui::pos2(x.max(rect.left()), rect.top()), egui::pos2((x + w).min(rect.right()), rect.bottom()))
        }
    };
    if fill.width() > 0.0 {
        p.rect_filled(fill, r, t.accent);
    }
}

/// A print job has already reached the spool worker; cancellation belongs to the system queue.
fn print_status_progress(app: &PhotocraftApp, ui: &mut egui::Ui, j: &JobInfo) {
    let t = Tokens::get(ui.ctx());
    let (bar_w, bar_h) = if t.pro { (120.0, 6.0) } else { (140.0, 6.0) };
    let more = app.session.jobs().len().saturating_sub(1);
    let (xr, xresp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
    if xresp.hovered() {
        ui.painter().rect_filled(xr, t.radius_sm, t.hover);
    }
    crate::icons::paint(ui, xr, "x", 11.0, if xresp.hovered() { t.text } else { t.text_dim });
    xresp.on_hover_text(tl!("Manage submitted jobs in the system print queue"));
    ui.label(RichText::new(percent(j)).color(t.text_dim).size(11.5).monospace());
    let (br, _) = ui.allocate_exact_size(vec2(bar_w, bar_h), Sense::hover());
    bar(ui, br, shown_fraction(j), &t);
    let label = if more > 0 { format!("{} (+{more})", tl!(&j.label)) } else { tl!(&j.label).to_owned() };
    ui.label(RichText::new(label).color(t.text_dim).size(12.0));
}

/// Progress that has been reported, or `None` (indeterminate) while it's still 0.
fn shown_fraction(j: &JobInfo) -> Option<f32> {
    (j.progress > 0.0).then_some(j.progress)
}

fn percent(j: &JobInfo) -> String {
    // Nothing yet reported: the bar is indeterminate, so no number.
    if j.progress > 0.0 { whole_percent(j.progress) } else { String::new() }
}

/// "45%": rounded down, so a job reads 100% only once it's done.
fn whole_percent(fraction: f32) -> String {
    format!("{:.0}%", (fraction.clamp(0.0, 1.0) * 100.0).floor())
}

/// A save's progress as Photoshop words it in the status bar and the tab title: "Saving 45%"
/// (#3389).
fn saving_percent(j: &JobInfo) -> String {
    crate::i18n::fmt(tl!("Saving {percent}"), &[("percent", &whole_percent(j.progress))])
}

/// "Saving 45%" while a save of document `doc` runs, for its tab title; `None` otherwise.
pub fn save_progress(app: &PhotocraftApp, doc: DocId) -> Option<String> {
    let save = app.jobs.saves.iter().find(|s| s.doc == doc && !s.ended)?;
    app.session.job(save.job).map(|j| saving_percent(&j))
}

/// The status bar's job readout: "Gaussian Blur ▬▬▬▭▭ 45 %  ×", and for a save "Saving 45% ▬▬▬▭▭  ×"
/// (the file name on hover). Draws nothing when no job runs.
pub fn status_progress(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let Some(j) = job_in_view(app) else { return };
    let saving = app.jobs.saves.iter().any(|s| s.job == j.id);
    let t = Tokens::get(ui.ctx());
    let (bar_w, bar_h) = if t.pro { (120.0, 6.0) } else { (140.0, 6.0) };
    let more = app.session.jobs().len().saturating_sub(1);
    if matches!(j.command.as_str(), "file.print" | "file.printOneCopy") {
        print_status_progress(app, ui, &j);
        return;
    }
    // Right to left: ×, percentage, bar, label.
    let (xr, xresp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
    if xresp.hovered() {
        ui.painter().rect_filled(xr, t.radius_sm, t.hover);
    }
    crate::icons::paint(ui, xr, "x", 11.0, if xresp.hovered() { t.text } else { t.text_dim });
    let xresp = xresp.on_hover_text(tl!("Cancel (Esc)"));
    if !saving {
        ui.label(RichText::new(percent(&j)).color(t.text_dim).size(11.5).monospace());
    }
    let (br, _) = ui.allocate_exact_size(vec2(bar_w, bar_h), Sense::hover());
    bar(ui, br, shown_fraction(&j), &t);
    let name = if saving { saving_percent(&j) } else { tl!(&j.label).to_owned() };
    let label = if more > 0 { format!("{name} (+{more})") } else { name };
    let resp = ui.label(RichText::new(label).color(t.text_dim).size(12.0));
    if saving {
        resp.on_hover_text(tl!(&j.label));
    }
    if xresp.clicked() {
        cancel(app, j.id);
    }
}

/// The modal progress window for a job locking the active document (Photoshop shows one for
/// long filters): title, status, bar, percentage and elapsed time, Cancel. Appears after
/// [`DIALOG_DELAY_MS`]; Esc cancels (see [`tick`]). A save shows it only when it runs in the
/// foreground (Save in Background off), and then at once, so nothing can be clicked meanwhile; a
/// background save shows its progress in the tab and the status bar instead.
pub fn dialog(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let j = match foreground_save(app) {
        Some(j) => j,
        None => {
            let Some(j) = app.session.active_job() else { return };
            // AI runs have their own card (`ai_progress`), which doesn't block the window.
            // The browser keeps the page's own progress (the job time was always 0 there until the
            // statistics needed it): no new dialog over a phone's canvas.
            if cfg!(target_arch = "wasm32") || j.elapsed_ms < DIALOG_DELAY_MS || app.jobs.saves.iter().any(|s| s.job == j.id) || crate::ai_progress::follows(app, j.id) {
                return;
            }
            j
        }
    };
    let t = Tokens::get(ctx);
    let mut cancel_it = false;
    // Photoshop doesn't dim the window behind its progress dialog either.
    let modal = egui::Modal::new(egui::Id::unique("job-progress")).backdrop_color(Color32::from_black_alpha(36)).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.label(RichText::new(localize_label(&j.label)).font(crate::theme::semibold(15.0)));
        ui.add_space(4.0);
        crate::widgets::hairline(ui);
        ui.add_space(10.0);
        let msg = if j.message.is_empty() || j.message == j.label { tl!("Working…").to_string() } else { localize_message(&j.message) };
        ui.label(RichText::new(msg).color(t.text_dim));
        ui.add_space(8.0);
        let (br, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
        bar(ui, br, shown_fraction(&j), &t);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(percent(&j)).color(t.text_faint).size(11.5));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(elapsed(j.elapsed_ms)).color(t.text_faint).size(11.5));
            });
        });
        ui.add_space(12.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            cancel_it = crate::widgets::secondary_button(ui, tl!("Cancel"), 84.0).clicked();
            ui.label(RichText::new(tl!("Esc to cancel")).color(t.text_faint).size(11.0));
        });
    });
    // A click on the backdrop doesn't cancel the work; Esc is handled in `tick`.
    let _ = modal;
    if cancel_it {
        cancel(app, j.id);
    }
}

/// A job's label in the UI language. Engine labels stay English for the CLI and MCP; the ones
/// that carry a name ("Installing Inter") are catalogued as templates.
pub fn localize_label(label: &str) -> String {
    match label.strip_prefix("Installing ") {
        Some(family) if !family.is_empty() => crate::i18n::fmt(tl!("Installing {family}"), &[("family", family)]),
        _ => tl!(label).to_string(),
    }
}

/// A job's progress message in the UI language (the Google Fonts downloads' messages are catalogued).
pub fn localize_message(msg: &str) -> String {
    match msg {
        "Loading the font index" => tl!("Loading the font index").to_string(),
        "Downloading the licence" => tl!("Downloading the licence").to_string(),
        _ => match msg.strip_prefix("Downloading ") {
            Some(file) if !file.is_empty() => crate::i18n::fmt(tl!("Downloading {file}"), &[("file", file)]),
            _ => msg.to_string(),
        },
    }
}

fn elapsed(ms: f64) -> String {
    let s = (ms / 1000.0).max(0.0);
    if s < 60.0 { format!("{s:.1} s") } else { format!("{}:{:02}", (s / 60.0).floor() as u64, (s % 60.0).floor() as u64) }
}

/// Translate worker messages in the shell, keeping the engine/control protocol language-neutral.
fn open_message(message: &str) -> String {
    if message.is_empty() { tl!("Reading…").to_string() } else { format!("{}…", tl!(message)) }
}

/// Where the opening card drew its parts last frame (tests check that everything fits, #2423).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpenCardRects {
    pub card: Rect,
    pub title: Rect,
    pub cancel: Rect,
}

fn open_card_rects_id() -> egui::Id {
    egui::Id::unique("open-card-rects")
}

/// The opening card's parts as drawn last frame, if it was shown.
pub fn open_card_rects(ctx: &egui::Context) -> Option<OpenCardRects> {
    ctx.data(|d| d.get_temp::<OpenCardRects>(open_card_rects_id()))
}

/// The card's width and padding, and the height it has when the title and message fit one line.
const OPEN_CARD_WIDTH: f32 = 340.0;
const OPEN_CARD_PAD: f32 = 18.0;
const OPEN_CARD_MIN_HEIGHT: f32 = 132.0;

/// The canvas area of an opening tab: the file name, a bar and Cancel, centred on the
/// workspace backdrop. The name and the message stay on one line (truncated with "…", the full
/// text on hover) and the card grows to fit its rows, so nothing lands outside it (#2423).
pub fn open_card(app: &mut PhotocraftApp, ui: &mut egui::Ui, job: JobId) {
    let Some(tab) = app.jobs.opens.iter().find(|o| o.job == job).cloned() else { return };
    let Some(j) = app.session.job(job) else { return };
    let t = Tokens::get(ui.ctx());
    let area = ui.available_rect_before_wrap();
    ui.painter().rect_filled(area, 0.0, t.canvas);
    // A PSD's merged image, as soon as the job has read it: the page shows at once, the card
    // below it while the layers are built.
    let shown = app.jobs.opens.iter_mut().find(|o| o.job == job).is_some_and(|tab| preview_image(ui, area, tab));
    if shown && tab.quiet {
        let line = Rect::from_min_size(area.min, vec2(area.width(), 2.0));
        let done = Rect::from_min_size(line.min, vec2(line.width() * shown_fraction(&j).unwrap_or(0.0).clamp(0.0, 1.0), line.height()));
        ui.painter().rect_filled(done, 0.0, t.accent);
        return;
    }
    let row = CardRow { name: &tab.name, message: open_message(&j.message), fraction: shown_fraction(&j), percent: percent(&j), cancel: true };
    if card(ui, area, card_height_id(job), shown, &row) {
        cancel(app, job);
    }
}

/// What the opening card shows.
struct CardRow<'a> {
    name: &'a str,
    message: String,
    fraction: Option<f32>,
    percent: String,
    /// Cancel can stop the open (not once the document is in place).
    cancel: bool,
}

/// Where the card of open `job` keeps its height from frame to frame.
fn card_height_id(job: JobId) -> egui::Id {
    egui::Id::unique(("open-card-height", job))
}

/// Draws the opening card in `area` (at its bottom when a preview `shown` above it), as tall as
/// its content needed last frame (`height_id`). True when Cancel was clicked.
fn card(ui: &mut egui::Ui, area: Rect, height_id: egui::Id, shown: bool, row: &CardRow<'_>) -> bool {
    let t = Tokens::get(ui.ctx());
    // Centre the card at the height its content needed last frame; the background is painted
    // once the rows are laid out, so a taller content (a long translation) still gets a card.
    let height = ui.ctx().data(|d| d.get_temp::<f32>(height_id)).unwrap_or(OPEN_CARD_MIN_HEIGHT);
    let centre = if shown { egui::pos2(area.center().x, area.bottom() - height / 2.0 - OPEN_CARD_PAD) } else { area.center() };
    let card = Rect::from_center_size(centre, vec2(OPEN_CARD_WIDTH, height));
    let fill = ui.painter().add(egui::Shape::Noop);
    let border = ui.painter().add(egui::Shape::Noop);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(card.shrink(OPEN_CARD_PAD)));
    let title = child
        .add(egui::Label::new(RichText::new(crate::i18n::fmt(tl!("Opening {name}"), &[("name", row.name)])).font(crate::theme::semibold(14.0))).truncate())
        .rect;
    child.add_space(4.0);
    child.add(egui::Label::new(RichText::new(&row.message).color(t.text_dim).size(12.0)).truncate());
    child.add_space(10.0);
    let (br, _) = child.allocate_exact_size(vec2(child.available_width(), 8.0), Sense::hover());
    bar(&child, br, row.fraction, &t);
    child.add_space(10.0);
    let mut cancel_it = false;
    let mut cancel_rect = Rect::NOTHING;
    child.horizontal(|ui| {
        ui.label(RichText::new(&row.percent).color(t.text_faint).size(11.5));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(row.cancel, |ui| {
                let r = crate::widgets::secondary_button(ui, tl!("Cancel"), 76.0);
                cancel_it = r.clicked();
                cancel_rect = r.rect;
            });
        });
    });
    let content = child.min_rect();
    let needed = (content.height() + 2.0 * OPEN_CARD_PAD).max(OPEN_CARD_MIN_HEIGHT);
    let card = Rect::from_min_size(card.min, vec2(OPEN_CARD_WIDTH, height.max(needed)));
    ui.painter().set(fill, egui::Shape::rect_filled(card, t.radius_lg, t.card));
    ui.painter().set(border, egui::Shape::rect_stroke(card, t.radius_lg, Stroke::new(1.0, t.card_border), egui::StrokeKind::Inside));
    if (needed - height).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(height_id, needed));
        ui.ctx().request_repaint();
    }
    ui.ctx().data_mut(|d| d.insert_temp(open_card_rects_id(), OpenCardRects { card, title, cancel: cancel_rect }));
    cancel_it && row.cancel
}

/// Where a document of `size` pixels shows in a canvas `area` at fit on screen, as the canvas
/// will show it once open (the preview it replaces doesn't jump).
fn fit_rect(area: Rect, size: egui::Vec2, ppp: f32) -> Rect {
    // As `view_xform::fit_view`: 20 points around, never past one image pixel per screen pixel.
    let k = ((area.width() - 40.0) / size.x.max(1.0)).min((area.height() - 40.0) / size.y.max(1.0)).min(1.0 / ppp.max(0.01)).max(0.0);
    Rect::from_center_size(area.center(), size * k)
}

/// While an open's document `idx` (the active one) lands: draw its canvas offscreen and, until
/// that is current, what stood in for it in `area` (its preview or the opening card, as during
/// the decode, else the document shown before).
pub(crate) fn landing(app: &mut PhotocraftApp, ui: &mut egui::Ui, idx: usize, area: Rect) -> StandIn {
    let Some(l) = app.jobs.landing.clone() else { return StandIn::Canvas };
    if app.session.documents().get(idx).map(|st| st.doc.id) != Some(l.doc) {
        app.jobs.landing = None;
        return StandIn::Canvas;
    }
    let ready = crate::canvas::prewarm(app, ui.ctx(), idx, false);
    if ready || crate::gpu_canvas::now_ms() - l.started_ms > LANDING_TIMEOUT_MS {
        app.jobs.landing = None;
        return StandIn::Canvas;
    }
    ui.ctx().request_repaint();
    if let Some(prev) = l.previous.and_then(|d| app.session.documents().iter().position(|st| st.doc.id == d)) {
        return StandIn::Previous(prev);
    }
    let t = Tokens::get(ui.ctx());
    ui.painter().rect_filled(area, 0.0, t.canvas);
    if let Some(PreviewTexture(tex, size)) = &l.texture {
        let r = fit_rect(area, *size, ui.ctx().pixels_per_point());
        ui.painter().image(tex.id(), r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
    }
    if let Some((name, job)) = &l.card {
        // Decoded: the bar full while the page is drawn, nothing left to cancel.
        let row = CardRow { name, message: tl!("Rendering…").to_string(), fraction: Some(1.0), percent: whole_percent(1.0), cancel: false };
        let height_id = job.map_or_else(|| egui::Id::unique(("open-card-height-landing", l.doc)), card_height_id);
        card(ui, area, height_id, l.texture.is_some(), &row);
    }
    StandIn::Drawn
}

/// A document put in place at once (from the decoded-document cache): until its canvas is drawn
/// ([`landing`]) the document shown before stays (`previous`), else the opening card shows
/// (none when `quiet`).
pub(crate) fn land(app: &mut PhotocraftApp, doc: DocId, name: &str, quiet: bool, previous: Option<DocId>) {
    let previous = previous.filter(|p| *p != doc);
    let card = (previous.is_none() && !quiet).then(|| (name.to_string(), None));
    app.jobs.landing = (previous.is_some() || card.is_some()).then(|| Landing { previous, ..Landing::new(doc, None, card) });
}

/// Draws an opening PSD's preview at fit in `area` (true once there is one), uploading it once
/// (the texture goes with the tab).
fn preview_image(ui: &egui::Ui, area: Rect, tab: &mut OpenTab) -> bool {
    if tab.texture.is_none() {
        let Some(slot) = &tab.preview else { return false };
        let guard = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(p) = guard.as_ref() else { return false };
        let (w, h) = (p.width as usize, p.height as usize);
        if w == 0 || h == 0 || p.rgba.len() != w * h * 4 {
            return false;
        }
        let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &p.rgba);
        let tex = ui.ctx().load_texture(format!("open-preview-{}", tab.job.0), img, egui::TextureOptions::LINEAR);
        tab.texture = Some(PreviewTexture(tex, vec2(p.doc_width as f32, p.doc_height as f32)));
    }
    let Some(PreviewTexture(tex, size)) = &tab.texture else { return false };
    let r = fit_rect(area, *size, ui.ctx().pixels_per_point());
    ui.painter().image(tex.id(), r, Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
    true
}

/// Open tabs for the tab strips: (job, title, progress).
pub fn open_tabs(app: &PhotocraftApp) -> Vec<(JobId, String, f32)> {
    app.jobs.opens.iter().map(|o| (o.job, o.name.clone(), app.session.job(o.job).map_or(0.0, |j| j.progress))).collect()
}

/// Draw one opening tab's progress underline inside tab rect `r`.
pub fn tab_underline(ui: &egui::Ui, r: Rect, frac: f32, t: &Tokens) {
    let line = Rect::from_min_max(egui::pos2(r.left() + 4.0, r.bottom() - 3.0), egui::pos2(r.right() - 4.0, r.bottom() - 1.0));
    ui.painter().rect_filled(line, 1.0, t.field_border);
    let f = Rect::from_min_size(line.min, vec2(line.width() * frac.clamp(0.0, 1.0), line.height()));
    ui.painter().rect_filled(f, 1.0, t.accent);
}

/// Jobs for `ui.inspect`.
pub fn inspect(app: &PhotocraftApp) -> Value {
    json!({
        "running": app.session.jobs(),
        "queued": app.jobs.queued.iter().map(|q| q.name.clone()).collect::<Vec<_>>(),
        "opening": app.jobs.opens.iter().map(|o| json!({"job": o.job.0, "name": o.name, "path": o.path, "preview": o.preview.as_ref().is_some_and(|p| p.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_some())})).collect::<Vec<_>>(),
        "saving": app.jobs.saves.iter().map(|s| json!({"job": s.job.0, "path": s.path})).collect::<Vec<_>>(),
        "focus": app.jobs.focus.map(|j| j.0),
        "background": app.background_jobs,
    })
}

/// Bytes shared with a background open without copying them again.
pub fn bytes(b: &[u8]) -> OpenSource {
    OpenSource::Bytes(Arc::new(b.to_vec()))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod localization_tests {
    #[test]
    fn opening_stages_follow_the_display_language() {
        for (code, reading, decoding) in [("zh-hans", "正在读取…", "正在解码…"), ("zh-hant", "正在讀取…", "正在解碼…"), ("en", "Reading…", "Decoding…")]
        {
            crate::i18n::with_language(crate::i18n::Lang::from_code(code).unwrap(), || {
                assert_eq!(super::open_message(""), reading);
                assert_eq!(super::open_message("Reading"), reading);
                assert_eq!(super::open_message("Decoding"), decoding);
                assert_eq!(super::open_message("Unknown stage"), "Unknown stage…");
            });
        }
    }
}
