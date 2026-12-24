use super::{
    CaptionStyle, Document, FileDialogFn, OsEvent, Value, dds_options_ui, jobs_ui, jpeg_options_ui, monitor_status, native_menu, screen_picker,
    targa_options_ui,
};

/// The error a save gets while another save waits on its format prompt.
pub(crate) const SAVE_OPTIONS_OPEN: &str = "Answer the TIFF, Targa, DDS or JPEG Options before starting another save";

/// The format answers a save takes instead of asking: the Targa bits per pixel (`"tgaBits"`),
/// the DDS options (`"ddsCompression"`, `"ddsMipmaps"`) and JPEG Options (`"quality"` 0–12,
/// `"jpegFormat"`). `None` asks in Save As and takes the default in automation saves, which never
/// prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FormatChoices {
    pub tga_bits: Option<photocraft_io::TgaBits>,
    pub dds: Option<photocraft_io::DdsOptions>,
    pub jpeg: Option<jpeg_options_ui::JpegChoice>,
}

impl FormatChoices {
    /// The answers in command or control call `cmd`'s params; a bad value is an error.
    pub fn from_params(params: &Value, cmd: &str) -> Result<Self, String> {
        Ok(FormatChoices {
            tga_bits: targa_options_ui::bits_param(params, cmd)?,
            dds: dds_options_ui::options_param(params, cmd)?,
            jpeg: jpeg_options_ui::choice_param(params, cmd)?,
        })
    }

    /// The answers in a recorded save step, read as leniently as the engine command that may have
    /// recorded it (see [`jpeg_options_ui::recorded_choice`]).
    pub(crate) fn from_step(params: &Value, cmd: &str) -> Result<Self, String> {
        Ok(FormatChoices {
            tga_bits: targa_options_ui::bits_param(params, cmd)?,
            dds: dds_options_ui::options_param(params, cmd)?,
            jpeg: jpeg_options_ui::recorded_choice(params, cmd)?,
        })
    }

    /// The export settings with these answers applied.
    pub fn apply(self, settings: ExportSettings) -> ExportSettings {
        let settings = ExportSettings { tga_bits: self.tga_bits.or(settings.tga_bits), dds: self.dds.unwrap_or(settings.dds), ..settings };
        match self.jpeg {
            Some(j) => j.apply(settings),
            None => settings,
        }
    }

    /// Adds the answers to a recorded save step.
    pub(crate) fn record(self, step: &mut Value) {
        if let Some(bits) = self.tga_bits {
            step["tgaBits"] = bits.bits().into();
        }
        if let Some(dds) = self.dds {
            dds_options_ui::record(dds, step);
        }
        if let Some(j) = self.jpeg {
            j.record(step);
        }
    }
}

/// Decode a file: (document, warnings about anything approximated or dropped).
pub type ImportFn = Box<dyn Fn(&str, &[u8], &photocraft_io::ImportOptions) -> Result<(Document, Vec<String>), String>>;

/// Encoder settings chosen in Export As (the file format comes from the name's extension).
#[derive(Clone, Debug, PartialEq)]
pub struct ExportSettings {
    /// JPEG quality 1–100 (None = codec default).
    pub jpeg_quality: Option<u8>,
    /// JPEG Options › Format Options: baseline, baseline optimized or progressive.
    pub jpeg_format: photocraft_codecs::JpegFormat,
    /// WebP: lossless (VP8L) rather than lossy (VP8 at [`Self::webp_quality`]).
    pub webp_lossless: bool,
    /// Lossy WebP quality 1–100 (None = codec default).
    pub webp_quality: Option<u8>,
    /// AVIF quality 1–100 (None = codec default).
    pub avif_quality: Option<u8>,
    /// AVIF encoder speed 1–10 (None = codec default).
    pub avif_speed: Option<u8>,
    /// TIFF: keep the layers (Photoshop layer data); `false` is "Discard Layers and Save a Copy".
    pub tiff_layers: bool,
    /// Embed the document's whole XMP packet. `true` by default (Save As keeps the metadata);
    /// Export As starts at Metadata: None, since the packet can carry the text of every type
    /// layer and one id per placed document (#647).
    pub xmp_all: bool,
    /// Targa: bits per pixel from Targa Options or Export As (`None`: 32 with an alpha channel or
    /// transparency, else 24).
    pub tga_bits: Option<photocraft_io::TgaBits>,
    /// DDS: the compression and mip chain from DDS Options (uncompressed without mipmaps unless
    /// chosen).
    pub dds: photocraft_io::DdsOptions,
    /// PSD/PSB: embed a thumbnail (Preferences › File Handling › Image Previews; see
    /// [`PhotocraftApp::save_settings`]).
    pub image_previews: bool,
    /// PSD/PSB: write the real merged image (Preferences › File Handling › Maximize PSD and PSB
    /// File Compatibility; see [`PhotocraftApp::save_settings`]).
    pub psd_maximize_compatibility: bool,
    /// Embed the document's ICC profile when the format supports it. On for Save As and, unless
    /// Export As turns it off, for export.
    pub embed_icc: bool,
    /// Embed EXIF, resolution and other non-XMP metadata when the format supports it. Export As
    /// turns this off for Metadata: None; Save As leaves it on.
    pub embed_metadata: bool,
    /// The path of the document's own file, which linked smart objects that PSD/PSB embed are
    /// resolved against ([`photocraft_io::ExportOptions::document_path`]).
    pub document_path: Option<std::path::PathBuf>,
    /// Native save cache owned by the open document; exports without one remain one-shot.
    pub pcraft_cache: Option<photocraft_io::PcraftExportCache>,
    /// PSD/PSB incremental save cache owned by the open document.
    pub psd_cache: Option<photocraft_io::PsdExportCache>,
    /// Read and embed the files linked smart objects name ([`photocraft_io::ExportOptions::read_linked_files`]).
    /// Off for automation saves, which are granted only their target.
    pub read_linked_files: bool,
}

/// Whether this build writes AVIF (the codecs' `avif` feature, which the apps turn on).
pub(crate) fn avif_writable() -> bool {
    photocraft_codecs::caps(photocraft_codecs::Format::Avif).write
}

/// An export dialog's format choices: `all` without `"avif"` when this build can't write it.
pub(crate) fn export_formats(all: &[&'static str]) -> Vec<&'static str> {
    all.iter().copied().filter(|f| *f != "avif" || avif_writable()).collect()
}

impl Default for ExportSettings {
    fn default() -> Self {
        ExportSettings {
            jpeg_quality: None,
            jpeg_format: photocraft_codecs::JpegFormat::Baseline,
            webp_lossless: true,
            webp_quality: None,
            avif_quality: None,
            avif_speed: None,
            tiff_layers: true,
            xmp_all: true,
            tga_bits: None,
            dds: photocraft_io::DdsOptions::default(),
            image_previews: true,
            psd_maximize_compatibility: true,
            embed_icc: true,
            embed_metadata: true,
            document_path: None,
            pcraft_cache: None,
            psd_cache: None,
            read_linked_files: true,
        }
    }
}

impl ExportSettings {
    /// The IO export options these encoder settings select. Save As and Export As share this so
    /// a profile or metadata choice cannot be applied in one and forgotten in the other.
    pub fn io_options(&self) -> photocraft_io::ExportOptions {
        let mut opts = photocraft_io::ExportOptions::default();
        if let Some(q) = self.jpeg_quality {
            opts.encode.jpeg_quality = q;
        }
        opts.encode.jpeg_format = self.jpeg_format;
        opts.encode.webp_lossless = self.webp_lossless;
        if let Some(q) = self.webp_quality {
            opts.encode.webp_quality = q;
        }
        if let Some(q) = self.avif_quality {
            opts.encode.avif_quality = q.clamp(1, 100);
        }
        if let Some(sp) = self.avif_speed {
            opts.encode.avif_speed = sp.clamp(1, 10);
        }
        opts.encode.embed_icc = self.embed_icc;
        opts.encode.embed_metadata = self.embed_metadata;
        opts.tiff_layers = self.tiff_layers;
        opts.xmp = if self.xmp_all { photocraft_io::XmpEmbed::All } else { photocraft_io::XmpEmbed::None };
        opts.tga_bits = self.tga_bits;
        opts.encode.dds = self.dds;
        opts.image_previews = self.image_previews;
        opts.psd_maximize_compatibility = self.psd_maximize_compatibility;
        opts.document_path = self.document_path.clone();
        opts.pcraft_cache = self.pcraft_cache.clone();
        opts.psd_cache = self.psd_cache.clone();
        opts.read_linked_files = self.read_linked_files;
        opts
    }
}

/// Whether a flat file at `path` keeps what a document holds beside its layers. Saved paths, layer
/// comps and a quick mask are in no flat file. A TIFF keeps the alpha channels, and a Targa or DDS
/// one, as its alpha; anything else keeps none. Guides don't count: they're not worth a Save As.
pub(crate) fn flat_file_keeps_extras(doc: &Document, path: &str) -> bool {
    if !doc.paths.is_empty() || !doc.layer_comps.is_empty() || doc.quick_mask.is_some() {
        return false;
    }
    match photocraft_engine::file_cmds::extension(path).as_deref() {
        Some("tif" | "tiff") => true,
        Some("tga" | "dds") => doc.channels.len() <= 1 && doc.channels.iter().all(|c| c.spot.is_none()),
        _ => doc.channels.is_empty(),
    }
}

/// The document's lone layer when it is a plain raster a flat file keeps: visible, at full
/// opacity, in Normal mode, with no masks, effects or blending restrictions (#2234).
pub(crate) fn plain_raster(doc: &Document) -> Option<&photocraft_doc::Layer> {
    match doc.layers.as_slice() {
        [layer]
            if matches!(layer.content, photocraft_doc::LayerContent::Raster(_))
                && layer.visible
                && layer.opacity >= 1.0
                && layer.fill_opacity >= 1.0
                && layer.mask.is_none()
                && layer.vector_mask.is_none()
                && layer.effects.items.is_empty()
                && layer.effects.psd_raw.is_none()
                && matches!(layer.blend, photocraft_color::BlendMode::Normal | photocraft_color::BlendMode::PassThrough)
                && photocraft_compose::channel_weights(layer, doc.mode).is_none()
                && !photocraft_compose::blend_if_active(layer, doc.mode) =>
        {
            Some(layer)
        }
        _ => None,
    }
}

/// Encode a document: (file bytes, warnings about anything approximated or dropped).
pub type ExportFn = Box<dyn Fn(&Document, &str, &ExportSettings) -> Result<(Vec<u8>, Vec<String>), String>>;

pub type WriteFn = Box<dyn FnMut(&str, &[u8]) -> Result<(), String>>;

/// [`WriteFn`] from any thread.
pub type WriteAnywhereFn = std::sync::Arc<dyn Fn(&str, &[u8]) -> Result<(), String> + Send + Sync>;

/// A download written a piece at a time (the browser's: a Blob grown chunk by chunk), so a big
/// export (a ZIP of pages) is never whole in the app's memory. Made on the page's thread, used
/// from a worker. Dropping it without [`DownloadStream::finish`] discards what it got.
pub trait DownloadStream: Send {
    /// The next piece of the file.
    fn push(&mut self, chunk: Vec<u8>) -> Result<(), String>;
    /// The file is complete: hand it to the user.
    fn finish(self: Box<Self>) -> Result<(), String>;
}

/// Starts a [`DownloadStream`] for a download named `name`.
pub type DownloadStreamFn = Box<dyn Fn(&str) -> Result<Box<dyn DownloadStream>, String>>;

/// What a file on disk looked like when a document last read or wrote it: File › Save asks
/// before replacing a file another app changed since (#6596).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub len: u64,
    pub modified: Option<std::time::SystemTime>,
}

/// See [`Services::file_saved`].
pub type FileSavedFn = Box<dyn FnMut(&str, (u32, u32), usize, Result<(), &String>, f64)>;

/// The [`FileStamp`] of the file at a path, `None` when it can't be read.
/// Background saves call it on their worker.
pub type FileStampFn = std::sync::Arc<dyn Fn(&str) -> Option<FileStamp> + Send + Sync>;

/// Whether two paths name one entry in one folder on disk; false when either can't be read.
pub type SameFileFn = Box<dyn Fn(&str, &str) -> bool>;

/// Encode a document and write it to a path, reporting the stage to the job; returns the export
/// warnings. Runs on a worker thread (see [`Services::save_file`]). It must call
/// [`jobs_ui::SaveCtl::commit`] right before replacing the file, and write nothing if that fails.
pub type SaveFileFn = std::sync::Arc<dyn Fn(&Document, &str, &ExportSettings, &jobs_ui::SaveCtl) -> Result<Vec<String>, String> + Send + Sync>;

/// The revision a document counts as saved at after `written` went to its writer: that one when
/// the writer confirms the bytes were stored, else still `previous`, so the document stays
/// unsaved. A browser download is only a request the user can cancel (#4962).
pub(crate) fn saved_revision_after_write(confirmed: bool, written: u64, previous: u64) -> u64 {
    if confirmed { written } else { previous }
}

/// Who a finished save serves.
#[derive(Clone, Copy)]
pub(crate) enum SaveKind {
    /// Interactive: arm the document's file and fire user-configured hooks.
    User,
    /// Automation: flat formats stay copies (#2579) and hooks never fire.
    Automation,
}

/// Read bytes through the desktop control session's authorized read root.
pub type AutomationReadFn = Box<dyn FnMut(&str) -> Result<(String, Vec<u8>), String>>;

/// Write bytes through the desktop control session's authorized write root.
pub type AutomationWriteFn = Box<dyn FnMut(&str, &[u8]) -> Result<(), String>>;

/// Load a directory-form `.pcraft` through the authorized read root, returning its display
/// name (the file name) and the loaded document. `Ok(None)` marks a regular file: the
/// caller falls back to the bytes path for the zip form.
pub type AutomationOpenPcraftFn = Box<dyn FnMut(&str) -> Result<Option<(String, Document)>, String>>;

/// Reject engine commands which still perform ambient filesystem I/O.
pub type AutomationCommandFn = Box<dyn Fn(&str, &Value) -> Result<(), String>>;

/// Open a URL in the system browser (native) — reliable cross-platform, unlike `ctx.open_url`.
pub type OpenUrlFn = Box<dyn Fn(&str) -> Result<(), String>>;
/// Fetches a URL (at most so many bytes), off the UI's thread, and calls back with its bytes.
pub type FetchFn = Box<dyn Fn(String, u64, Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>)>;

pub type EncodePngFn = Box<dyn Fn(u32, u32, &[u8]) -> Result<Vec<u8>, String>>;

/// Put an RGBA8 image (width, height, pixels) on the OS clipboard.
pub type ClipboardSetFn = Box<dyn FnMut(u32, u32, &[u8]) -> Result<(), String>>;

/// Read an RGBA8 image from the OS clipboard. `Ok(None)` means no image is available;
/// `Err` means the contents could not be read and must not invalidate the internal copy.
pub type ClipboardGetFn = Box<dyn FnMut() -> Result<Option<(u32, u32, Vec<u8>)>, String>>;

/// Whether the last clipboard read found no way to reach the OS clipboard at all.
pub type ClipboardUnreadableFn = Box<dyn Fn() -> bool>;

/// Platforms that read the OS clipboard asynchronously (the web): before a paste, start reading
/// it. True when a read started: the paste waits for it, and the shell calls
/// [`PhotocraftApp::resume_clipboard_paste`] once [`ClipboardGetFn`] returns what was read. False
/// when what `clipboard_get_image` returns is already current (the page's `paste` event just
/// delivered it) or the clipboard can't be read.
pub type ClipboardRefreshFn = Box<dyn FnMut() -> bool>;
/// Shared queue of (file name, bytes) delivered asynchronously.
pub type Inbox = std::sync::Arc<std::sync::Mutex<Vec<(String, Vec<u8>)>>>;
/// Read the saved preferences text (`None` when there is none yet).
pub type LoadTextFn = Box<dyn FnMut() -> Option<String>>;
/// Persist the preferences text.
pub type SaveTextFn = Box<dyn FnMut(&str) -> Result<(), String>>;

/// Where a text of the app's (preferences, the TypeR workspace) is kept.
pub trait TextStore {
    fn load(&mut self) -> Option<String>;
    fn save(&mut self, text: &str) -> Result<(), String>;
}
/// One save, to run where the store is: it may read what is there first.
pub type StoreJob = Box<dyn FnOnce(&mut dyn TextStore) -> Result<(), String> + Send>;
/// Hands a [`StoreJob`] over to run off the window's thread; the newest replaces one still waiting.
pub type HandOverFn = Box<dyn FnMut(StoreJob) -> Result<(), String>>;
pub type SystemThemeFn = Box<dyn Fn(&egui::Context) -> Option<egui::Theme>>;
pub type PhotoshopShortcutsFn = Box<dyn FnMut() -> Option<(String, String)>>;
pub struct Recoverable {
    pub key: String,
    pub name: String,
    pub path: Option<String>,
    pub load: Box<dyn FnOnce() -> Result<RecoveredDocument, String> + Send + 'static>,
}
pub type RecoveryDiscovery = Box<dyn FnOnce() -> (Vec<Recoverable>, Vec<String>) + Send>;
pub type DiscoverRecoveryFn = Box<dyn FnMut() -> RecoveryDiscovery>;
/// Queue an immutable document/history checkpoint. Success means accepted, not saved.
pub type AutosaveFn =
    Box<dyn FnMut(&std::sync::Arc<Document>, photocraft_ops::HistoryCheckpoint, u64, Option<&str>, Option<&str>, serde_json::Value) -> Result<(), String>>;
/// Retire a closed document's checkpoint off the UI thread; inherited keys remain owned until completion.
pub type DiscardAutosaveFn = Box<dyn FnMut(u64, Option<&str>) -> Result<(), String>>;
/// Forgets what the autosaver keeps for document `id` to write its next checkpoint quickly (the
/// handles of its tiles): it went to sleep (`page_sleep`), and its pixels must go.
pub type ReleaseAutosaveFn = Box<dyn FnMut(u64)>;
pub struct AutosaveCompletion {
    pub document_id: u64,
    pub revision: u64,
    pub result: Result<(), String>,
    pub retired: bool,
}
pub type PollAutosaveFn = Box<dyn FnMut() -> Vec<AutosaveCompletion>>;
pub struct RecoveredDocument {
    pub key: String,
    pub path: Option<String>,
    pub document: Document,
    pub history: Option<photocraft_ops::HistoryCheckpoint>,
    pub context: serde_json::Value,
}
#[derive(Default)]
pub struct RecoveryBatch {
    pub documents: Vec<RecoveredDocument>,
    pub errors: Vec<String>,
}
/// Load recoverable checkpoints without consuming their durable originals.
pub type RecoverFn = Box<dyn FnMut() -> RecoveryBatch>;
/// Append text to a file (History Log).
pub type AppendTextFn = Box<dyn FnMut(&str, &str) -> Result<(), String>>;

/// Requests from the operating system since the last call (see [`OsEvent`]).
pub type OsEventsFn = Box<dyn FnMut() -> Vec<OsEvent>>;

/// Ends the app the platform's own way (see [`Services::quit`]).
pub type QuitFn = Box<dyn FnMut()>;

/// Where the OS pointer is now, in egui points within the window; `None` when unknown.
pub type CursorPosFn = Box<dyn FnMut(&egui::Context) -> Option<egui::Pos2>>;

/// Whether Caps Lock is toggled on, read from the OS. `None` where the platform cannot
/// report it (native Wayland): the cursor then follows the cursor preference (#1758).
pub type CapsLockFn = Box<dyn FnMut() -> bool>;

/// Keeps an undecorated window's OS frame from offsetting its content and pointer (#2246).
/// Called once per frame; `None` when the window is decorated or the platform needs no fixing.
pub type WindowFrameFn = Box<dyn FnMut()>;

/// The caption buttons' current style ([`Services::caption_style`]).
pub type CaptionStyleFn = Box<dyn Fn(&egui::Context) -> CaptionStyle>;

/// Physical right mouse button or stylus barrel button down (Windows; read for brush resize).
pub type RightButtonDownFn = Box<dyn Fn() -> bool + Send + Sync>;

/// Whether `write` writes the file at a path ([`Services::writes_in_place`]).
pub type WritesInPlaceFn = Box<dyn Fn(&str) -> bool + Send + Sync>;

/// Where a file handed over by its contents can be written back ([`Services::own_file`]).
pub type OwnFileFn = Box<dyn Fn(&str, usize) -> Option<String> + Send + Sync>;

/// Told of the path a save starts writing ([`Services::save_starts`]).
pub type SaveStartsFn = Box<dyn Fn(&str) + Send + Sync>;

/// Platform services injected by the app binary (file dialogs, codecs), keeping this crate free of
/// I/O dependencies.
#[derive(Default)]
pub struct Services {
    /// User-initiated desktop/browser pixel sampling.
    pub screen_pick: Option<screen_picker::Service>,
    /// Decode a file's bytes into a document (PSD, PNG, JPEG, …).
    pub import: Option<ImportFn>,
    /// Encode a document for a file name (format chosen by extension).
    pub export: Option<ExportFn>,
    /// Background save over the automation write authority (`app.save`, #2017): same worker
    /// contract as `save_file`, but the bytes go through the capability-scoped workspace.
    pub automation_save: Option<SaveFileFn>,
    /// Show an Open or Save dialog without waiting for it (see `file_dialog`).
    pub file_dialog: Option<FileDialogFn>,
    /// Write bytes to a path (native) or trigger a download (web).
    pub write: Option<WriteFn>,
    /// `write` where any thread can (the desktop): a background export writes its files where it
    /// makes them, as a slow disk held the window for up to a minute. `None`: `write`, here (a
    /// browser's download).
    pub write_anywhere: Option<WriteAnywhereFn>,
    /// A download written as it is made ([`DownloadStream`]), where the platform has one (the
    /// web); without it such exports are written with [`Self::write`] once complete.
    pub download_stream: Option<DownloadStreamFn>,
    /// A file encoded in the background (Export As, Save a Copy, Compile PSD) was written or
    /// failed: its path, the document's size and layer count, and how long it took (ms). The web
    /// counts it in the usage statistics, as its `export` service does for inline saves.
    pub file_saved: Option<FileSavedFn>,
    /// Size and modification time of a file (native); `None` on the web, where Save never
    /// writes back to a file.
    pub file_stamp: Option<FileStampFn>,
    /// Whether two paths name one entry in one folder (native): a save dialog's answer and the
    /// path the save writes to after Lowercase Extension, on a file system that ignores letter
    /// case. A hard link is another entry. A save asks before replacing an entry it finds
    /// different (`replace_prompt`).
    pub same_file: Option<SameFileFn>,
    /// `write` only asks for the bytes to be kept (a browser download, which the user can
    /// cancel and which reports nothing back), so a save through it names the document but
    /// leaves its changes unsaved and the leave-page guard armed (#4962).
    pub write_unconfirmed: bool,
    /// Paths `write` does write (with `write_unconfirmed`): on the web, a file picked to open or
    /// with Save As that the browser writes in place. A save there leaves the document saved.
    pub writes_in_place: Option<WritesInPlaceFn>,
    /// The path of a file opened from its contents (its name and size), when it can be written
    /// back: on the web, one picked or dropped whose handle the browser gave.
    pub own_file: Option<OwnFileFn>,
    /// Called on the window's thread as a save starts: the web asks for the permission to write.
    pub save_starts: Option<SaveStartsFn>,
    /// Encode and write in one step on a worker thread, so a large save doesn't freeze the
    /// window (#2017). With background jobs on, saves use it instead of `export` and `write`.
    pub save_file: Option<SaveFileFn>,
    /// File access used only by control/MCP requests. Interactive dialogs keep
    /// using `file_dialog` and `write` with the user's authority.
    pub automation_read: Option<AutomationReadFn>,
    pub automation_write: Option<AutomationWriteFn>,
    pub automation_open_pcraft: Option<AutomationOpenPcraftFn>,
    pub automation_command: Option<AutomationCommandFn>,
    /// Same policy as [`Self::automation_command`], as a function pointer the engine calls for
    /// each step of `actions.play`. Installed on the session only while a control request or
    /// an automation-driven [`PhotocraftApp::run`] runs, so a local play of a recorded `file.*` step still works.
    pub automation_authorize: Option<fn(&str, &serde_json::Value) -> photocraft_engine::Result<()>>,
    /// Encode an RGBA8 image as PNG (used for screenshots and `ui.render`).
    pub encode_png: Option<EncodePngFn>,
    /// Open a URL in the system browser (native). Falls back to `ctx.open_url` (web) when unset.
    pub open_url: Option<OpenUrlFn>,
    /// Gets a file from the internet, for what a person turned on (Font Finder's catalog).
    pub fetch: Option<FetchFn>,
    /// The desktop's launch-time update check (`update_notice`): the shell fills in the manifest.
    pub update_check: Option<crate::update_notice::UpdateCheck>,
    /// Preferences ▸ General ▸ Beep When Done: the platform's default beep, played when a
    /// background job finishes successfully. `None` in the web build (and in tests).
    pub beep: Option<fn()>,
    /// Taps the phone's vibration for this many milliseconds (the browser's `navigator.vibrate`),
    /// when an AI run finishes.
    pub vibrate: Option<fn(u32)>,
    /// Starts a background check for published releases (desktop, outside Flatpak).
    pub check_updates: Option<photocraft_engine::updates_cmds::CheckFn>,
    /// Files delivered asynchronously (web drag-and-drop): drained every frame and opened as
    /// documents.
    pub inbox: Option<Inbox>,
    /// Files delivered asynchronously for a drop onto the active document's canvas (web
    /// drag-and-drop, routed by [`PhotocraftApp::dropped_on_canvas`]): placed as layers like a
    /// desktop canvas drop (Place Embedded, each in Free Transform).
    pub place_inbox: Option<Inbox>,
    /// OS clipboard images: copies go out, screenshots and images from other apps come in.
    pub clipboard_set_image: Option<ClipboardSetFn>,
    pub clipboard_get_image: Option<ClipboardGetFn>,
    pub clipboard_refresh: Option<ClipboardRefreshFn>,
    /// Code loaded after the first frame (the web build's module chunks): commands that need it
    /// wait for it ([`crate::code_gate`]). `None` when everything is there from the start.
    pub code_wait: Option<crate::code_gate::CodeWait>,
    /// True when the last `clipboard_get_image` read had no clipboard to read, as in a Flatpak on
    /// Wayland (#5031), rather than a clipboard that holds no image. `None` where that can't happen.
    pub clipboard_unreadable: Option<ClipboardUnreadableFn>,
    /// Preferences persistence: the platform config directory on native, browser storage on
    /// the web (see `prefs_ui`).
    pub load_prefs: Option<LoadTextFn>,
    pub save_prefs: Option<SaveTextFn>,
    /// Saves the preferences instead of `save_prefs`, off the window's thread (the desktop app):
    /// reading what the file holds, merging and writing it took up to a second there.
    pub save_prefs_later: Option<HandOverFn>,
    /// The error of a handed over save that failed since, once.
    pub prefs_save_failed: Option<Box<dyn FnMut() -> Option<String>>>,
    /// Wait for the saves handed over (the app is closing), the TypeR workspace's too.
    pub prefs_flush: Option<Box<dyn FnMut()>>,
    /// Seconds to wait after a preference change before writing (a burst writes once); 0 writes
    /// in the frame of the change. The web waits: its storage write blocks the page.
    pub prefs_debounce_s: f64,
    /// Write preferences as compact JSON (browser storage) instead of indented (a file).
    pub prefs_compact: bool,
    /// The TypeR workspace (script, cursor, style library, settings; `typer::persist`): a file
    /// in the config directory on native, browser storage on the web.
    pub load_typer: Option<LoadTextFn>,
    pub save_typer: Option<SaveTextFn>,
    /// The error of a TypeR save that `save_typer` handed over and failed since, once.
    pub typer_save_failed: Option<Box<dyn FnMut() -> Option<String>>>,
    /// Wall-clock milliseconds since the Unix epoch, for timestamps the engine can't take itself
    /// (it has no clock on wasm): the browser's `Date.now`. `None` = the engine's system clock.
    pub clock: Option<fn() -> f64>,
    /// Photoshop's live keyboard shortcut set, imported once at first launch (`kys_import`).
    pub photoshop_shortcuts: Option<PhotoshopShortcutsFn>,
    pub system_theme: Option<SystemThemeFn>,
    /// The native window is connected directly to a Wayland compositor.
    pub is_wayland: bool,
    /// On Wayland, the shell command that starts this install under XWayland, where native file
    /// drops work (#386); `None` when there is no X server to run it on.
    pub xwayland_command: Option<String>,
    /// Crash-recovery autosave (Preferences › File Handling) and recovery at launch.
    pub autosave: Option<AutosaveFn>,
    /// Finish every queued crash-recovery autosave and wait for it, with outcomes like
    /// `autosave_results`. For a session that ends without asking: the window's graphics device
    /// was lost (see `gpu_status::check_window`).
    pub flush_autosaves: Option<PollAutosaveFn>,
    /// Checkpoint only documents with unsaved changes, and remove a document's checkpoint once
    /// it is saved (the browser, whose storage is small); off natively, where a saved document
    /// keeps its checkpoint for its undo history.
    pub autosave_unsaved_only: bool,
    /// Also checkpoint a few seconds after each edit (at most [`crate::prefs_ui::EDIT_MAX_WAIT_MS`]
    /// after the first one not checkpointed yet) and as soon as a background job starts on a
    /// document, not only every N minutes: the browser, where a phone drops a tab without warning
    /// and the autosave timer alone lost minutes of work.
    pub autosave_after_edit: bool,
    /// The shell can list its recovery checkpoints at any time (the browser): File › Recover
    /// Documents… is enabled and asks it to (`recovery_ui`).
    pub recovery_menu: bool,
    pub discard_autosave: Option<DiscardAutosaveFn>,
    pub release_autosave: Option<ReleaseAutosaveFn>,
    pub poll_autosave: Option<PollAutosaveFn>,
    pub recover: Option<RecoverFn>,
    pub discover_recovery: Option<DiscoverRecoveryFn>,
    /// History Log text file output.
    pub append_text: Option<AppendTextFn>,
    /// OS requests (macOS open-documents / quit Apple events), polled every frame.
    pub os_events: Option<OsEventsFn>,
    /// The pointer position read from the OS (desktop) or from the page's drag events (web):
    /// file drops carry none, and the window gets no pointer events during an OS drag (see
    /// `file_open::DropTarget`).
    pub cursor_pos: Option<CursorPosFn>,
    /// Caps Lock toggled on (desktop; `None` on Wayland and the web). Read once per frame, so
    /// the canvas can show the precise crosshair for painting tools, whatever the preference.
    pub caps_lock: Option<CapsLockFn>,
    /// Keeps the undecorated window borderless, so the content and the pointer stay aligned
    /// (Windows custom title bar, #2246). Called once per frame; `None` when the window is
    /// decorated or the platform needs no fixing.
    pub window_frame: Option<WindowFrameFn>,
    /// How the custom title bar's caption buttons look and where they sit (Linux: the desktop's
    /// style and button layout). Read every frame, with the context to wake when it changes;
    /// `None` keeps Windows' buttons at the right end.
    pub caption_style: Option<CaptionStyleFn>,
    /// Physical right mouse button or pen barrel button currently down.
    pub right_button_down: Option<RightButtonDownFn>,
    /// The persistent brush preset store, loading in the background (desktop; see
    /// `photocraft_engine::preset_store`). Attached to the session once it arrives; without
    /// one, brush presets are session-only unless the shell attached a store before startup.
    pub preset_store: Option<std::sync::mpsc::Receiver<photocraft_engine::preset_store::Opened>>,
    /// Reads the displays and their ICC profiles in the background (desktop macOS; see
    /// `monitor_status`). Without one, the canvas uses the profile chosen in Color Settings, or sRGB.
    pub read_displays: Option<monitor_status::ReadDisplaysFn>,
    /// The macOS menu bar, when the desktop app installed one; the in-window menus are hidden then.
    pub native_menu: Option<native_menu::NativeMenu>,
    /// Type › Load Fonts… in the browser: the page's font file or folder picker
    /// (see `user_fonts_ui`). Without one, the app's file dialog picks font files.
    pub pick_fonts: Option<crate::user_fonts_ui::PickFontsFn>,
    /// Ends the app once leaving is settled (nothing unsaved, or the prompt answered), instead of
    /// letting eframe close the window. macOS: `-[NSApplication terminate:]`. Closing the window
    /// while AppKit's run loop is still going crashes or hangs Touch Bar Macs (#1575, #1458).
    /// Without one, eframe closes the window and the app ends with it.
    pub quit: Option<QuitFn>,
}
