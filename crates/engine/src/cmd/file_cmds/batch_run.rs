use super::open::import_at_raw_ppi;
use super::paths::{extension, file_name, join, list_images, read_file, stem};
use super::processing::parse_steps;
use super::save::{SaveOpts, save_doc};
use super::{Arc, Document, EngineError, Result, Session, Value, batch_naming, json, str_param};

/// Inputs of a batch command: `"input"` is a folder or an array of files.
pub(crate) fn batch_inputs(p: &Value, cmd: &str) -> Result<Vec<String>> {
    let inputs = match p.get("input").or_else(|| p.get("files")) {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(Value::String(dir)) => list_images(input_folder(dir, cmd)?)?,
        _ => return Err(EngineError::BadParams { cmd: cmd.into(), msg: "missing \"input\" (folder or array of files)".into() }),
    };
    nonempty(inputs, p, cmd)
}

/// The input folder, refused when none was chosen.
fn input_folder<'a>(dir: &'a str, cmd: &str) -> Result<&'a str> {
    if dir.trim().is_empty() {
        return Err(EngineError::BadParams { cmd: cmd.into(), msg: "choose the input folder (Browse…)".into() });
    }
    Ok(dir)
}

/// A run with no image to process says so (it ended with nothing written and no message).
fn nonempty<T>(inputs: Vec<T>, p: &Value, cmd: &str) -> Result<Vec<T>> {
    if inputs.is_empty() {
        let at = p.get("input").and_then(Value::as_str).unwrap_or("the input");
        return Err(EngineError::BadParams { cmd: cmd.into(), msg: format!("no images to process in {at}") });
    }
    Ok(inputs)
}

/// One input of a batch run: the file, and the folder it sits in relative to the input folder
/// (`""` at the top level, `"a/b"` two levels down), which its result keeps under `output`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BatchInput {
    pub path: String,
    pub rel_dir: String,
}

/// Subfolders below a batch input folder are walked at most this deep ("Include All Subfolders").
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) const MAX_SUBFOLDER_DEPTH: usize = 32;

/// A batch over subfolders lists at most this many files; a larger tree is an error, not a run
/// that silently stops partway.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) const MAX_SUBFOLDER_FILES: usize = 100_000;

/// [`batch_inputs`] for the commands whose Photoshop dialog has "Include All Subfolders" (Batch,
/// Image Processor): with `"includeSubfolders": true` a folder input also yields the images in its
/// subfolders, each tagged with its relative folder. `output` (when inside the input folder, as
/// the dialog's default `<input>/batch` is) is not walked, so a rerun doesn't process its results.
pub(crate) fn batch_inputs_tree(p: &Value, cmd: &str, output: &str) -> Result<Vec<BatchInput>> {
    let recurse = match p.get("includeSubfolders") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(EngineError::BadParams { cmd: cmd.into(), msg: "\"includeSubfolders\" must be true or false".into() }),
    };
    match p.get("input").or_else(|| p.get("files")) {
        Some(Value::String(dir)) if recurse => nonempty(list_images_tree(input_folder(dir, cmd)?, output, cmd)?, p, cmd),
        _ => Ok(batch_inputs(p, cmd)?.into_iter().map(|path| BatchInput { path, rel_dir: String::new() }).collect()),
    }
}

/// The images under `dir` and its subfolders: each folder's files sorted by name, then its
/// subfolders in name order (depth first). Bounded by [`MAX_SUBFOLDER_DEPTH`] and
/// [`MAX_SUBFOLDER_FILES`]; a folder reached twice (a symlink loop) is walked once, and `skip`
/// (the output folder) is left out.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn list_images_tree(dir: &str, skip: &str, cmd: &str) -> Result<Vec<BatchInput>> {
    use std::path::{Path, PathBuf};
    let canon = |p: &Path| std::fs::canonicalize(p).ok();
    let root = Path::new(dir);
    let root_canon = canon(root).ok_or_else(|| EngineError::Other(format!("{dir}: cannot open the folder")))?;
    let skip = if skip.is_empty() { None } else { canon(Path::new(skip)) };
    let mut seen = std::collections::HashSet::new();
    seen.insert(root_canon);
    let mut out = Vec::new();
    // Depth first with an explicit stack (no recursion): (folder, relative folder, depth).
    let mut stack: Vec<(PathBuf, String, usize)> = vec![(root.to_path_buf(), String::new(), 0)];
    while let Some((folder, rel, depth)) = stack.pop() {
        let shown = folder.to_string_lossy().into_owned();
        // The top folder must be readable; a subfolder that isn't is skipped.
        let files = match list_images(&shown) {
            Ok(f) => f,
            Err(e) if depth == 0 => return Err(e),
            Err(_) => continue,
        };
        if out.len().saturating_add(files.len()) > MAX_SUBFOLDER_FILES {
            return Err(EngineError::BadParams { cmd: cmd.into(), msg: format!("{dir} holds more than {MAX_SUBFOLDER_FILES} images with its subfolders") });
        }
        out.extend(files.into_iter().map(|path| BatchInput { path, rel_dir: rel.clone() }));
        if depth >= MAX_SUBFOLDER_DEPTH {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&folder) else { continue };
        let mut subs: Vec<(String, PathBuf)> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .filter_map(|p| Some((p.file_name()?.to_string_lossy().into_owned(), p)))
            .collect();
        subs.sort();
        // Pushed in reverse so the stack pops them in name order.
        for (name, sub) in subs.into_iter().rev() {
            let Some(c) = canon(&sub) else { continue };
            if skip.as_ref() == Some(&c) || !seen.insert(c) {
                continue;
            }
            let rel = if rel.is_empty() { name } else { format!("{rel}/{name}") };
            stack.push((sub, rel, depth + 1));
        }
    }
    Ok(out)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn list_images_tree(dir: &str, _skip: &str, _cmd: &str) -> Result<Vec<BatchInput>> {
    Err(EngineError::Other(format!("cannot list {dir}: no file system on the web")))
}

/// Opens each input in a scratch session, runs `f` on it and saves it to `output` as `format`
/// (`"same"` keeps the input's extension); errors per file are collected, not fatal. Inputs from
/// subfolders go to their relative folder under `output` (created as needed), so `a/x.png` and
/// `b/x.png` don't collide. `f` gets the
/// output path and returns `true` when it wrote the result there itself (Batch writes what a
/// recorded save marked); otherwise the active document is saved after it. A raw opens at
/// `raw_ppi` (the user's Raw Defaults); progress and cancellation go through `ctx`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn process_tree(
    raw_ppi: f64,
    inputs: &[BatchInput],
    output: &str,
    format: &str,
    save: SaveOpts,
    suffix: &str,
    ctx: &crate::jobs::JobCtx,
    f: &dyn Fn(&mut Session, &str) -> Result<bool>,
) -> Result<Value> {
    let outputs: Vec<(&str, String)> = inputs
        .iter()
        .map(|BatchInput { path, rel_dir }| {
            let ext = if format == "same" { same_format(path) } else { format.trim_start_matches('.').to_ascii_lowercase() };
            (path.as_str(), join(&join(output, rel_dir), &format!("{}{suffix}.{ext}", stem(path))))
        })
        .collect();
    process_outputs(raw_ppi, &outputs, save, ctx, f)
}

/// The extension a batch output takes with Format "Same": the input's own, except for formats
/// Capishot opens but can't write, camera raws above all (#5799: a folder of ARWs failed on
/// every file), GIMP files (`gz` is the last extension of `.xcf.gz`), Photoshop templates and the
/// codec formats without a writer in this build. Those are saved as PSD, the format Photoshop's
/// Save As offers for a raw. An input whose file name has no extension (a dot in a folder name
/// doesn't count) is saved as PNG.
pub(super) fn same_format(path: &str) -> String {
    const IMPORT_ONLY: &[&str] =
        &["pdn", "kra", "krz", "af", "afdesign", "afphoto", "afpub", "heic", "heif", "hif", "svg", "svgz", "cin", "pcx", "xpm", "xcf", "xcfgz", "gz", "psdt"];
    let ext = extension(path).unwrap_or_else(|| "png".into());
    let no_writer = photocraft_codecs::from_extension(&ext).is_some_and(|f| !f.caps().write);
    if photocraft_io::raw::EXTENSIONS.contains(&ext.as_str()) || IMPORT_ONLY.contains(&ext.as_str()) || no_writer { "psd".into() } else { ext }
}

#[cfg(test)]
#[test]
fn same_format_takes_the_file_names_extension() {
    assert_eq!(same_format("/in/a.PNG"), "png");
    assert_eq!(same_format("/in/IMG_0001.ARW"), "psd");
    assert_eq!(same_format("/in/a.kra"), "psd");
    assert_eq!(same_format("/in/IMG_0001.HEIC"), "psd");
    assert_eq!(same_format("/in/logo.svg"), "psd");
    assert_eq!(same_format("/in/scan.cin"), "psd");
    // Formats Capishot opens and does not write are saved as PSD.
    for name in ["/in/scan.dcm", "/in/scan.DICOM", "/in/scan.dc3", "/in/page.xcf", "/in/page.xcf.gz", "/in/page.xcfgz", "/in/card.psdt"] {
        assert_eq!(same_format(name), "psd", "{name}");
    }
    for f in photocraft_codecs::Format::ALL.into_iter().filter(|f| f.caps().read && !f.caps().write) {
        for ext in f.extensions() {
            assert_eq!(same_format(&format!("/in/a.{ext}")), "psd", "{f:?} .{ext}");
        }
    }
    assert_eq!(same_format("/in/a.pam"), "pam");
    assert_eq!(same_format("/in/a.dds"), "dds");
    // No extension in the file name: PNG, not the path after a dot in a folder name.
    assert_eq!(same_format("/in/v1.2/scan"), "png");
    assert_eq!(same_format("C:\\in.d\\scan"), "png");
    assert_eq!(same_format("/in/.hidden"), "png");
}

/// Each input, one after the other: progress after each (`ctx`, with the next file's name), and
/// a cancel stops before the next file and within a step that checks it (the steps run under
/// `ctx`); what was written by then stays.
fn process_outputs(raw_ppi: f64, outputs: &[(&str, String)], save: SaveOpts, ctx: &crate::jobs::JobCtx, f: &dyn Fn(&mut Session, &str) -> Result<bool>) -> Result<Value> {
    let mut files = Vec::new();
    let mut errors = Vec::new();
    let mut written = OutputClaims::default();
    let total = outputs.len().max(1) as f32;
    for (i, (path, out)) in outputs.iter().enumerate() {
        ctx.check()?;
        ctx.progress(i as f32 / total, &file_name(path));
        let r = (|| -> Result<()> {
            written.check(out).map_err(EngineError::Other)?;
            let bytes = read_file(path)?;
            // The scratch sessions have default preferences; a raw opens at the user's Raw Defaults.
            let mut scratch = Session::new();
            scratch.set_inline_job_ctx(Some(ctx.clone()));
            let doc = import_at_raw_ppi(raw_ppi, &file_name(path), &bytes)?;
            scratch.add_document(doc, Some(path.to_string()));
            if !f(&mut scratch, out)? {
                let d = scratch.active().ok_or(EngineError::NoDocument)?;
                save_doc(&d.doc, out, save)?;
            }
            Ok(())
        })();
        match r {
            Ok(()) => {
                written.record(out, path);
                files.push(out.clone());
            }
            Err(EngineError::Cancelled) => return Err(EngineError::Cancelled),
            Err(e) => errors.push(json!({"file": path, "error": e.to_string()})),
        }
    }
    ctx.progress(1.0, "");
    Ok(json!({"files": files, "errors": errors}))
}

/// The output paths a batch run has written, so a later input whose output name matches an
/// earlier one's (`a.png` and `a.jpg` saved as JPEG, or the same name in two input folders) is
/// reported instead of silently replacing that result (#420, #422). Names are compared ignoring
/// case, because macOS and Windows file systems do.
#[derive(Default)]
pub struct OutputClaims(pub(super) std::collections::HashMap<String, String>);

impl OutputClaims {
    /// `Err` (naming the earlier input) when `out` was already written in this run.
    pub fn check(&self, out: &str) -> std::result::Result<(), String> {
        match self.0.get(&out.to_lowercase()) {
            Some(first) => Err(format!("not written: {out} already holds the result of {first} from this run (same output name)")),
            None => Ok(()),
        }
    }
    /// Remember that `input`'s result was written to `out`.
    pub fn record(&mut self, out: &str, input: &str) {
        self.0.insert(out.to_lowercase(), input.to_string());
    }
}

/// A recorded Save, Save As, Save a Copy or Export As, which marks the result Batch writes to its
/// destination (Photoshop's "Override Action 'Save As' Commands"). An Export As also says how:
/// its format and quality when Batch's format is "same" (see [`export_as_output`]).
pub(crate) fn batch_save_point(id: &str) -> bool {
    matches!(id, "file.save" | "file.saveAs" | "file.saveACopy" | EXPORT_AS)
}

/// Capishot's File › Export › Export As, as an action records it (the shell runs it).
const EXPORT_AS: &str = "file.export.exportAs";

/// A Photoshop Save or Save As the import kept as `actions.photoshopStep` (a folder destination,
/// a format Capishot doesn't write, a mismatched extension). Batch decides where and how the
/// result is written, so such a step still marks it, as Photoshop's override does.
fn kept_save_event(id: &str, p: &Value) -> bool {
    id == crate::atn_cmds::PHOTOSHOP_STEP && p.get("event").and_then(Value::as_str).is_some_and(|e| e == "save" || e == "save ")
}

/// The name a step shows in the Actions panel: a kept Photoshop step's own, else its command's.
fn step_name(id: &str, p: &Value) -> String {
    if let Some(name) = p.get("name").and_then(Value::as_str).filter(|_| id == crate::atn_cmds::PHOTOSHOP_STEP) {
        return name.to_string();
    }
    crate::commands::find(id)
        .map(|c| c.label.trim_end_matches('…').to_string())
        .or_else(|| crate::shell_commands::SHELL_COMMANDS.iter().find(|c| c.0 == id).map(|c| c.1.trim_end_matches('…').to_string()))
        .unwrap_or_else(|| id.to_string())
}

/// The steps Batch plays, and the ones it leaves out with their names (`{"step", "command",
/// "name"}`, `step` counting from 0 in `raw`): view steps and the shell's saves that don't mark
/// the result (Quick Export) change nothing in the written file.
pub(super) fn batch_steps(raw: Vec<(String, Value)>) -> (Vec<(String, Value)>, Vec<Value>) {
    let mut steps = Vec::with_capacity(raw.len());
    let mut skipped = Vec::new();
    for (i, (id, params)) in raw.into_iter().enumerate() {
        if kept_save_event(&id, &params) {
            steps.push(("file.saveAs".to_string(), json!({})));
        } else if batch_keeps_step(&id) && id != "file.export.quickExport" {
            steps.push((id, params));
        } else {
            skipped.push(json!({"step": i, "command": id, "name": step_name(&id, &params)}));
        }
    }
    (steps, skipped)
}

/// A step's params as Batch plays it for the result at `out`: a recorded Save for Web export goes
/// beside that result (its name, the export's own extension) instead of the folder it was
/// recorded in, which is another computer's in a downloaded action, so every page is exported.
fn batch_params(id: &str, params: &Value, out: &str) -> Value {
    if id != "file.export.saveForWebLegacy" {
        return params.clone();
    }
    let mut p = params.clone();
    let ext = p.get("path").and_then(Value::as_str).and_then(extension).unwrap_or_else(|| "png".into());
    let dir = std::path::Path::new(out).parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    p["path"] = json!(join(&dir, &format!("{}.{ext}", stem(out))));
    p
}

/// The format and save options a recorded Export As step asks for: its format, and its quality
/// (JPEG and lossy WebP on the 1..100 scale, AVIF's own) and AVIF speed.
fn export_as_output(p: &Value) -> Option<(String, SaveOpts)> {
    let format = p.get("format").and_then(Value::as_str)?.to_ascii_lowercase();
    let quality = p.get("quality").and_then(Value::as_f64).filter(|q| q.is_finite()).map(|q| q.clamp(1.0, 100.0));
    let lossless = p.get("lossless").and_then(Value::as_bool).unwrap_or(false);
    let mut save = SaveOpts::default();
    match format.as_str() {
        // Photoshop's 0-12 scale, which `SaveOpts::quality` holds.
        "jpg" | "jpeg" => save.quality = quality.map(|q| (q - 1.0) * 12.0 / 99.0),
        "webp" if !lossless => save.quality = quality.map(|q| (q - 1.0) * 12.0 / 99.0),
        "avif" => {
            save.avif_quality = quality.map(|q| q.round() as u8);
            save.avif_speed = p.get("speed").and_then(Value::as_f64).filter(|s| s.is_finite()).map(|s| s.clamp(1.0, 10.0).round() as u8);
        }
        _ => {}
    }
    Some((format, save))
}

/// Whether Batch and droplets keep a recorded step: save points mark the result, while other
/// shell-only saves and view steps (zoom, fit) don't change the output (#2752).
pub(crate) fn batch_keeps_step(id: &str) -> bool {
    (batch_save_point(id) || !crate::actions_cmds::shell_save_command(id)) && !crate::actions_cmds::shell_view_command(id)
}

pub(super) fn batch(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "file.automate.batch";
    let raw =
        parse_steps(p.get("steps").or_else(|| p.get("action")).ok_or_else(|| EngineError::BadParams { cmd: cmd.into(), msg: "missing \"steps\"".into() })?)?;
    // Each result goes to the destination folder, which overrides the action's recorded Save /
    // Save As steps: they only mark the result.
    let (steps, skipped) = batch_steps(raw);
    if let Some((id, _)) = steps.iter().find(|(id, _)| !batch_save_point(id) && crate::commands::find(id).is_none()) {
        return Err(EngineError::BadParams { cmd: cmd.into(), msg: format!("unknown command `{id}` in the action") });
    }
    let output = str_param(p, "output", cmd)?.to_string();
    let inputs = batch_inputs_tree(p, cmd, &output)?;
    let mut format = p.get("format").and_then(Value::as_str).unwrap_or("same").to_string();
    // A recorded Export As (the last save point) writes its own format and quality where Batch
    // keeps each file's format: an action that exports AVIF batches to AVIF.
    let export_as = steps.iter().rev().find(|(id, _)| batch_save_point(id)).filter(|(id, _)| id == EXPORT_AS).and_then(|(_, p)| export_as_output(p));
    // Steps that call another action play it from the caller's actions; the playback stack comes
    // along so an action that batches itself is caught as a recursive call.
    let list = match p.get("calledActions") {
        None | Some(Value::Null) => s.actions.list.clone(),
        // A droplet brings the actions it calls (#2794) and runs with those alone.
        Some(v) => {
            let list: Vec<crate::actions_cmds::Action> =
                serde_json::from_value(v.clone()).map_err(|e| EngineError::BadParams { cmd: cmd.into(), msg: format!("\"calledActions\": {e}") })?;
            if list.len() > 4096 {
                return Err(EngineError::BadParams { cmd: cmd.into(), msg: "\"calledActions\" holds more than 4096 actions".into() });
            }
            list
        }
    };
    // A batch inside a played action charges its inputs × steps (at least one each: an input is read,
    // decoded and saved even with no steps) to the playback tree it is in and
    // hands the count on, so a batch of batches can't multiply past the limit. A top-level batch
    // is not limited by it.
    let mut playback_steps = 0;
    if s.actions.playing > 0 {
        playback_steps = s.actions.playback_steps.saturating_add((steps.len().max(1) as u64).saturating_mul(inputs.len() as u64));
        if playback_steps > crate::actions_cmds::MAX_PLAYBACK_STEPS {
            return Err(EngineError::BadParams { cmd: cmd.into(), msg: "this batch would exceed the playback step limit of the action that runs it".into() });
        }
        s.actions.playback_steps = playback_steps;
    }
    let actions = crate::actions_cmds::ActionState {
        list,
        playing: s.actions.playing,
        playback_stack: s.actions.playback_stack.clone(),
        playback_steps,
        ..Default::default()
    };
    let mut save = SaveOpts::from_params(s, p, cmd)?;
    if let Some((export_format, export_save)) = export_as.filter(|_| format == "same") {
        format = export_format;
        save.quality = save.quality.or(export_save.quality);
        save.avif_quality = save.avif_quality.or(export_save.avif_quality);
        save.avif_speed = save.avif_speed.or(export_save.avif_speed);
    }
    // A recorded JPEG or WebP Save As keeps its quality when Batch writes that format and asks
    // for none of its own, as Photoshop's override keeps the step's format options.
    let family = |e: &str| if e == "jpeg" { "jpg".to_string() } else { e.to_ascii_lowercase() };
    if save.quality.is_none()
        && let Some((_, recorded)) = steps.iter().rev().find(|(id, _)| batch_save_point(id) && id != EXPORT_AS)
        && let (Some(q), Some(ext)) = (recorded.get("quality").and_then(Value::as_f64), recorded.get("path").and_then(Value::as_str).and_then(extension))
        && family(&ext) == family(&format)
    {
        save.quality = Some(q);
    }
    let names = batch_naming::plan(&inputs, &output, &format, p)?;
    let authorize = s.authorize;
    let raw_ppi = s.prefs().raw_defaults.resolution;
    // The files are read, played and written on a worker, a file at a time with progress and Esc
    // to cancel (cancelling keeps what was written): a folder of pages held the window for 13 to
    // 23 s. Inline when the session runs commands inline (scripts, a batch inside a played action).
    crate::jobs::run(
        s,
        "Batch",
        false,
        move |ctx| {
            let (r, carried) = batch_files(BatchRun { steps, actions, authorize, playback_steps, save, raw_ppi }, &inputs, names, &output, &format, ctx);
            r.map(|mut r| {
                r["skipped"] = Value::Array(skipped);
                (r, carried)
            })
        },
        |s, (r, carried): (Value, u64)| {
            if s.actions.playing > 0 {
                s.actions.playback_steps = carried;
            }
            Ok(r)
        },
    )
}

/// What every file of a batch plays and how it is written.
struct BatchRun {
    steps: Vec<(String, Value)>,
    actions: crate::actions_cmds::ActionState,
    authorize: Option<fn(&str, &Value) -> Result<()>>,
    playback_steps: u64,
    save: SaveOpts,
    raw_ppi: f64,
}

/// Plays `run.steps` on each input and writes its result ([`batch`]), with the playback steps the
/// files spent (carried from one to the next, failed or not, and back to the session).
fn batch_files(run: BatchRun, inputs: &[BatchInput], names: Option<Vec<String>>, output: &str, format: &str, ctx: &crate::jobs::JobCtx) -> (Result<Value>, u64) {
    let BatchRun { steps, actions, authorize, playback_steps, save, raw_ppi } = run;
    // Each input runs in its own scratch session, so what the played steps spend is carried from
    // one input to the next (failed or not) and back to this session, not restarted per input.
    let carried = std::cell::Cell::new(playback_steps);
    let carried = &carried;
    let run = move |scratch: &mut Session, out: &str| {
        scratch.authorize = authorize;
        scratch.actions = actions.clone();
        scratch.actions.playback_steps = carried.get();
        let result = (|| {
            // The document as the last recorded save found it, written once the action has run so a
            // failing step still writes nothing.
            let mut saved: Option<Arc<Document>> = None;
            for (id, params) in &steps {
                if batch_save_point(id) {
                    saved = Some(scratch.active().ok_or(EngineError::NoDocument)?.doc.clone());
                    continue;
                }
                let r = scratch.execute(id, batch_params(id, params, out))?;
                // A failed step inside a called action makes this file an error, not a saved result.
                if let Some(error) = crate::actions_cmds::nested_failure(id, &r) {
                    return Err(EngineError::Other(error));
                }
            }
            // While the saved document is still open the steps after the save reach the result too
            // (#3058), so it is saved after the action as usual. Closed after its save, or with another
            // document left active, it is written as the save found it.
            match saved {
                Some(doc) if scratch.active().is_none_or(|d| d.doc.id != doc.id) => {
                    save_doc(&doc, out, save)?;
                    Ok(true)
                }
                _ => Ok(false),
            }
        })();
        carried.set(scratch.actions.playback_steps);
        result
    };
    let r = match names {
        Some(names) => {
            let outputs: Vec<(&str, String)> = inputs.iter().map(|i| i.path.as_str()).zip(names).collect();
            process_outputs(raw_ppi, &outputs, save, ctx, &run)
        }
        None => process_tree(raw_ppi, inputs, output, format, save, "", ctx, &run),
    };
    (r, carried.get())
}
