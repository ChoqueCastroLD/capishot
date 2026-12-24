//! Capishot's first UI shell, built on egui/eframe.
//!
//! This crate is deliberately thin. Every action goes through
//! [`photocraft_engine::Session::execute`], and all UI state lives in [`state::UiState`] (plain
//! data). The [`control`] module exposes both to automation, so agents can drive and inspect every
//! part of the interface.
#![recursion_limit = "256"]
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

/// Translate a string literal into the current UI language: `tl!("Image Size…")`.
macro_rules! tl {
    ($s:expr) => {
        $crate::i18n::t($s)
    };
}
pub mod canvas;
pub mod control;
pub mod dialogs;
pub mod doc_ready;
pub mod doc_switch;
pub mod embed;
pub mod hosted;
pub mod dock;
pub mod file_dialog;
pub mod file_open;
pub mod frame_stages;
pub mod gpu_status;
pub mod i18n;
mod icon_data;
pub mod icons;
pub mod jobs_ui;
pub(crate) mod last_brush;
pub mod links;
pub mod memory_warning;
pub mod menu_catalog;
pub mod menus;
pub mod monitor_status;
pub mod notices;
pub mod panels;
pub mod preset_files_ui;
pub mod proxy;
pub mod render_path;
pub mod screenshot;
pub mod state;
pub mod texel_guard;
pub mod theme;
pub use titlebar::{Caption, CaptionFamily, CaptionIcon, CaptionIcons, CaptionStyle, RenderIconFn};
pub(crate) mod tool_memory;
pub mod tool_toast;
pub mod updates_ui;
pub mod widgets;
pub mod work_area;
// Capishot modules.
pub mod ai_model_gate;
pub mod ai_models_ui;
pub mod ai_gpu_guard;
pub mod ai_options_ui;
pub mod ai_progress;
pub mod ai_upscale_ui;
pub mod bubble_type_ui;
mod capishot_ui;
pub mod chrome_freeze;
pub(crate) mod clone_overlay;
pub mod code_gate;
pub mod cpu_canvas;
pub mod eyedrop;
pub mod touch_drag;
pub mod floaters;
pub mod font_folders_ui;
pub mod font_projects_ui;
pub mod profile_ui;
pub mod fonts_ui;
pub mod genfill_ui;
pub mod help_text;
pub mod lut_library_ui;
pub(crate) mod move_cpu;
pub mod mobile_sheet;
pub mod overlay_guard;
pub mod palette_search;
pub mod perf_counters;
pub mod perf_span;
pub mod perf_window;
pub mod recovery_ui;
pub mod remove_ai_ui;
pub(crate) mod refusal;
pub mod safe_area;
pub mod simple_ui;
pub mod telemetry;
pub mod touch_input;
pub mod touch_locks;
pub mod touch_nav;
pub mod touch_ui;
pub mod typer;
pub mod update_notice;
pub mod user_fonts_ui;
mod view_scroll;
#[cfg(not(target_arch = "wasm32"))]
pub mod win_update;
pub(crate) mod window_wake;
#[cfg(not(target_arch = "wasm32"))]
pub mod worker_pool;
pub mod zip_export_ui;

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};

use photocraft_doc::{DocId, Document};
use photocraft_engine::Session;
use serde_json::{Value, json};

pub use control::{ControlRequest, ControlResponse};
pub use file_dialog::{FileDialogAnswer, FileDialogFn, FileDialogReply, FileDialogRequest};
pub use file_open::{OsEvent, natural_cmp};
pub use state::{Tool, UiState};

mod app;
mod input;
mod prefs;
mod services;
mod text;
mod tools;

#[cfg(test)]
use app::layer_thumb_frame;
use app::read_dropped;
pub use app::{Opening, THUMBS_PER_FRAME, surface_fingerprint};
pub(crate) use app::{adjustment_layer_active, remember_new_document};
use canvas::ants;
pub use canvas::artboard_ui;
pub(crate) use canvas::cam_preview;
pub use canvas::canvas_autoscroll;
use canvas::canvas_popup;
pub use canvas::canvas_tool_menu;
pub use canvas::channel_view;
pub use canvas::gpu_canvas;
pub use canvas::guide_select;
pub use canvas::layer_pick_ui;
pub use canvas::move_ui;
pub use canvas::outline;
pub use canvas::paint_mouse;
pub use canvas::patch_preview;
pub use canvas::pattern_preview;
pub use canvas::pixel_grid;
pub use canvas::quick_pick;
pub use canvas::rotate_view;
pub use canvas::rulers;
pub use canvas::scrollbars;
pub use canvas::select_mask_view;
pub use canvas::snap_ui;
use canvas::tile_overlay;
use canvas::tool_cursor;
pub use canvas::tool_feedback;
pub use canvas::wheel_nav;
pub use canvas::zoom_hold;
pub use canvas::zoom_levels;
pub use canvas::zoom_window_fit;
pub use dialogs::adjust_dialog;
pub use dialogs::adjust_editors;
pub use dialogs::adjust_preview;
pub(crate) use dialogs::bitmap_dialog;
pub use dialogs::blur_pins;
pub use dialogs::brush_preset_dialog;
pub use dialogs::caf_ui;
use dialogs::camera_raw_detail_ui;
use dialogs::camera_raw_gpu;
use dialogs::camera_raw_preview_ui;
use dialogs::camera_raw_scope_ui;
pub use dialogs::camera_raw_ui;
pub use dialogs::channel_options_ui;
pub use dialogs::color_picker_ui;
pub use dialogs::color_range_ui;
pub use dialogs::color_table_ui;
pub use dialogs::credits;
pub use dialogs::dds_options_ui;
pub use dialogs::delete_layer_prompt;
pub use dialogs::dialog_alt_reset;
pub use dialogs::dialog_blend_ui;
pub use dialogs::discard_ui;
pub use dialogs::disk_change_prompt;
pub use dialogs::distort_ui;
pub use dialogs::duplicate_layer_ui;
pub use dialogs::edit_history;
pub use dialogs::export_dialog;
pub use dialogs::file_ui;
pub use dialogs::fill_ui;
pub use dialogs::filter_dialog;
use dialogs::filter_preview_ui;
pub use dialogs::flat_copy_ui;
pub use dialogs::psd_mode_ui;
pub use dialogs::save_original_ui;
pub mod page_sleep;
pub mod save_all;
pub use dialogs::gallery_ui;
pub use dialogs::guide_layout_ui;
pub use dialogs::history_options_ui;
pub use dialogs::jpeg_options_ui;
pub use dialogs::layer_picker;
pub use dialogs::layer_style;
pub use dialogs::liquify_ui;
pub use dialogs::mask_trash_prompt;
pub use dialogs::new_doc_ui;
pub use dialogs::new_group_ui;
pub use dialogs::new_guide_ui;
pub use dialogs::new_layer_ui;
pub use dialogs::open_prompt;
pub use dialogs::palette;
pub(crate) use dialogs::pattern_fill_ui;
pub use dialogs::rasterize_prompt;
pub use dialogs::replace_prompt;
use dialogs::rgb_histogram;
pub use dialogs::screen_picker;
pub use dialogs::select_mask_ui;
pub use dialogs::shape_dialog;
pub(crate) use dialogs::shape_fill_ui;
use dialogs::sizing;
pub use dialogs::smart_filter_dialog;
pub use dialogs::snapshot_dialog;
pub(crate) use dialogs::solid_fill_ui;
pub use dialogs::stack_dialog;
pub use dialogs::stroke_ui;
pub use dialogs::targa_options_ui;
pub use dialogs::tiff_options_ui;
pub use dialogs::vp_ui;
pub use dialogs::wide_angle_ui;
use input::alt_grab;
use input::blend_keys;
use input::control_click;
pub use input::hold_keys;
use input::layout_keys;
pub use input::nudge_bundle;
use input::opacity_keys;
use input::page_keys;
use input::scrub_wrap;
pub use input::shortcut_dispatch;
pub use input::shortcuts;
use input::single_line_drag;
pub use input::spring_tools;
pub use input::stylus;
use input::tool_shortcuts;
pub use input::touch_twins;
pub use menus::enable_rules;
pub use menus::menu_keys;
pub use menus::menu_nav;
pub use menus::native_menu;
pub use menus::parity;
#[cfg(feature = "plugins")]
pub use menus::plugin_ui;
pub use menus::view_cmds;
pub use menus::workspace_ui;
pub use panels::actions;
pub use panels::adjust_ui;
pub use panels::apply_color;
pub(crate) use panels::blend_preview;
use panels::brand;
pub use panels::brush_panel;
pub use panels::brush_preview;
pub use panels::brush_sections;
pub use panels::brushes_tab;
pub use panels::channels_panel;
pub use panels::chrome_ui;
pub use panels::clip_line_ui;
pub use panels::color_panel_ui;
pub use panels::comps_ui;
pub use panels::doc_props_ui;
pub use panels::histogram_panel;
pub use panels::history_menu_ui;
pub use panels::layer_filter_ui;
pub use panels::layer_menu_ui;
pub use panels::layer_props_ui;
use panels::layer_reveal;
pub use panels::layer_row_ui;
use panels::layer_transfer;
pub use panels::layer_tree_ui;
pub use panels::layers_panel_ui;
use panels::mask_props_ui;
pub use panels::mask_thumbs_ui;
use panels::panel_docking;
pub use panels::preset_panels;
pub use panels::props_layout;
pub use panels::smart_ui;
pub use panels::swatches_ui;
use panels::timeline_ui;
use panels::titlebar;
pub use panels::type_panels_ui;
use panels::variables_ui;
pub use prefs::flick_pan;
pub use prefs::kys_import;
pub use prefs::prefs_ui;
use prefs::pressure_curve_ui;

pub use services::{
    AppendTextFn, AutomationCommandFn, AutomationOpenPcraftFn, AutomationReadFn, AutomationWriteFn, AutosaveCompletion, AutosaveFn, CapsLockFn, CaptionStyleFn,
    ClipboardGetFn, ClipboardRefreshFn, ClipboardSetFn, ClipboardUnreadableFn, CursorPosFn, DiscardAutosaveFn, DiscoverRecoveryFn, DownloadStream,
    DownloadStreamFn, EncodePngFn, ExportFn, ExportSettings, FileSavedFn, FileStamp, FileStampFn, FormatChoices, HandOverFn, ImportFn, Inbox, LoadTextFn, OpenUrlFn,
    OsEventsFn, PhotoshopShortcutsFn, PollAutosaveFn, QuitFn, RecoverFn, Recoverable, RecoveredDocument, RecoveryBatch, RecoveryDiscovery, RightButtonDownFn,
    SameFileFn, SaveFileFn, SaveTextFn, Services, StoreJob, SystemThemeFn, TextStore, WindowFrameFn, WriteAnywhereFn, WriteFn, WritesInPlaceFn,
};
pub(crate) use services::{SAVE_OPTIONS_OPEN, avif_writable, export_formats, saved_revision_after_write};
pub use text::bidi_text;
pub use text::cjk_fonts;
pub use text::direction;
pub use text::egui_fonts;
use text::font_filters;
use text::font_preview;
pub use text::served_fonts;
use tools::align_bar;
pub use tools::analysis_ui;
pub use tools::anchor_tools;
pub use tools::artboard_tool;
pub(crate) use tools::brush_cursor;
pub use tools::brush_picker;
pub use tools::brush_resize;
pub use tools::bubble_text_ui;
use tools::cam_transform;
pub use tools::cas_transform;
pub use tools::corner_radius;
pub use tools::crop_mode;
pub use tools::crop_overlay;
pub use tools::crop_presets;
pub use tools::crop_shield;
pub use tools::crop_size;
pub use tools::crop_straighten;
pub use tools::crop_ui;
pub use tools::direct_select;
pub use tools::eraser_ui;
pub use tools::eyedropper_ui;
pub use tools::frame_tool;
pub use tools::gradient_ui;
pub use tools::lasso_ui;
pub use tools::magnetic_lasso_ui;
pub use tools::move_box;
pub use tools::move_distance;
pub use tools::move_hover;
pub use tools::move_lock;
pub use tools::move_mods;
pub use tools::object_finder;
pub use tools::font_finder_ui;
pub use tools::text_select_ui;
pub use tools::perspective_crop_ui;
pub use tools::perspective_ui;
pub use tools::puppet_ui;
pub use tools::remove_mask_ui;
pub use tools::retouch_ui;
use tools::shape_gradient_ui;
use tools::shape_options;
use tools::shape_paint_ui;
pub use tools::shape_stroke_ui;
pub use tools::slice_ui;
pub use tools::stroke_constraint;
pub use tools::stroke_trace;
pub use tools::stroke_trail;
pub use tools::symmetry_ui;
use tools::tool_reset;
pub use tools::transform_fx;
pub use tools::transform_tex;
pub use tools::transform_tool;
use tools::type_font_preview;
pub use tools::type_tool;
use tools::type_transform;
pub use tools::vector_ui;
pub use tools::warp_preview;
pub use tools::zoom_tool;
pub use widgets::field_tab;
pub use widgets::field_wheel;
use widgets::numeric_expression;
pub use widgets::point_curve;
pub use widgets::press_menu;
pub use widgets::swap_arrow;
use widgets::tab_strip;
pub use widgets::text_field_menu;
pub use widgets::tone;

/// The Info panel's cached sample: pixel x, y, document revision and Eyedropper Sample Size.
type InfoSampleKey = (i32, i32, u64, u32);

pub struct PhotocraftApp {
    pub session: Session,
    pub ui: UiState,
    pub services: Services,
    /// Canvas caches per (document, display): CPU textures hold monitor values; the GPU
    /// canvas state is shared (`canvas::GPU_OUTPUT`).
    canvases: HashMap<(DocId, u32), canvas::CanvasCache>,
    /// Navigator textures belong to open documents, not the lifetime of the egui context.
    navigator_textures: HashMap<DocId, canvas::NavigatorCache>,
    /// Navigator images being composited on the worker pool (the browser threads build).
    navigator_pending: HashMap<DocId, canvas::NavigatorPending>,
    /// Navigator images being redrawn a band per frame (the single-threaded browser build).
    navigator_bands: HashMap<DocId, canvas::NavigatorBands>,
    /// TypeR's page image being composited off the frame (`typer::shaper_ui`).
    typer_page: Option<typer::PageJob>,
    /// `canvas::display_doc`'s live-adjust and Duotone documents per document: (snapshot,
    /// preview key, the document shown).
    display_memo: HashMap<DocId, (std::sync::Weak<Document>, u64, std::sync::Arc<Document>)>,
    /// The main canvas's last GPU view of each document while it shows the plain document on
    /// the GPU canvas: the Navigator draws the same texture at its own size (#4518).
    navigator_gpu: HashMap<DocId, crate::gpu_canvas::ViewParams>,
    /// Documents whose GPU canvas texture holds the plain document (`canvas::ensure_gpu`).
    navigator_plain: std::collections::HashSet<DocId>,
    /// A host's tiles: named views' textures and extra cameras (`canvas::embedded_tiles`).
    tile_views: canvas::TileViews,
    /// Viewport pages of documents too large for their GPU texture set (`canvas::viewport_pages`).
    streams: HashMap<DocId, canvas::viewport_pages::Stream>,
    /// The Info panel's Color Sampler readouts for (document, revision) (`panels::sampler_readouts`).
    info_samplers: Option<panels::SamplerReadouts>,
    /// Display profile readings (#569).
    monitors: monitor_status::State,
    checker: Option<egui::TextureHandle>,
    drag: Option<canvas::Drag>,
    /// A Move-tool press landed on a locked layer: the first pointer move shows Photoshop's
    /// message (`move_lock`), a plain click shows nothing.
    pub(crate) move_blocked: bool,
    /// The tool pointer events go to this frame when it isn't the selected one: the Move tool
    /// while ⌘ is held (`hold_keys::cmd_moves`). Set by the canvas for its gestures, never saved.
    pub(crate) tool_override: Option<state::Tool>,
    /// The stroke being drawn, rendered by the engine (see `canvas::LiveStroke`).
    live_stroke: Option<canvas::LiveStroke>,
    /// A stroke released while its job was still rendering it, or whose command is a background
    /// job: committed when it has landed (see `canvas::LandingStroke`).
    landing_stroke: Option<Box<canvas::LandingStroke>>,
    /// The background job of the Healing Brush stroke just released, whose answer is taken when
    /// it lands (`retouch_ui::on_job_event`).
    pub(crate) healing_job: Option<photocraft_engine::jobs::JobId>,
    /// A live stroke just committed with its own pixels: the canvas caches that showed it
    /// refresh only what it drew after the step they showed (`canvas::damage_since`).
    committed_stroke: Option<canvas::CommittedStroke>,
    /// Whether the last retouching stroke's commit took the pixels its live stroke drew
    /// (`"fromLive"`) instead of rendering the stroke again (`retouch_ui::finish_stroke`).
    pub(crate) retouch_from_live: bool,
    /// A live stroke dropped uncommitted (a second finger turned the touch into navigation): the
    /// caches that showed it refresh only where it drew (`canvas::damage_since`).
    dropped_stroke: Option<canvas::DroppedStroke>,
    /// The simple interface is on this frame (`simple_ui::active`).
    pub(crate) simple: bool,
    /// Footprint trail of a retouching drag (see `stroke_trail`).
    trail: Option<stroke_trail::Trail>,
    /// The Remove Tool's and Remove with AI's masks waiting to run (Paint mask, then run), with
    /// their tint on the canvas and the eraser toggle (`remove_mask_ui`).
    pub(crate) remove_mask: remove_mask_ui::RemoveMasks,
    /// The open menus' items, reused between frames (`menus::ItemCache`).
    pub(crate) menu_cache: Option<menus::ItemCache>,
    /// Move tool drag shown live (`move_ui`).
    pub(crate) move_preview: Option<move_ui::MovePreview>,
    /// The GPU canvas fell back while drawing a Move preview in place: draw moved copies.
    pub(crate) move_in_place_off: bool,
    /// Move tool › Show Highlight on Rollover: the last hover answer (`move_hover`).
    pub(crate) move_hover: Option<move_hover::Hover>,
    /// Smart Guides distances shown with ⌘ held over the canvas: the last answer (`move_distance`).
    pub(crate) move_distance: Option<move_distance::Cache>,
    /// Object Selection › Object Finder: the hover preview (`object_finder`).
    pub(crate) object_finder: Option<object_finder::Finder>,
    /// The Text Selection tool's pieces (`text_select_ui`).
    pub(crate) text_select: text_select_ui::State,
    /// The Font Finder's window (`font_finder_ui`).
    pub(crate) font_finder: font_finder_ui::State,
    /// A blend mode hovered in the Layers panel, shown live (`blend_preview`).
    pub(crate) blend_preview: Option<blend_preview::BlendPreview>,
    /// Layers panel drag: temporary reordered document displayed until mouse release.
    pub(crate) reorder_preview: Option<layers_panel_ui::ReorderPreview>,
    /// Whether the currently dragged layer is over a valid destination this frame.
    pub(crate) reorder_preview_hit: bool,
    /// Patch Tool drag: the healed document at the pointer (`patch_preview`).
    pub(crate) patch_preview: Option<patch_preview::PatchPreview>,
    /// Content-Aware Move drag or box shown with its result (`cam_preview`).
    pub(crate) cam_preview: Option<cam_preview::CamPreview>,
    /// The pixels a Magnetic Lasso border follows (`magnetic_lasso_ui`).
    pub(crate) magnetic: magnetic_lasso_ui::Runtime,
    /// The next tool `Down` is a right-button drag that erases (see `paint_mouse`).
    secondary_erase: bool,
    /// The Brush or Pencil erase key is held this frame (`hold_keys::erase_held`, #3439).
    held_erase: bool,
    /// While a batch of recovered pointer samples is replayed, defer the live-stroke update to one
    /// call for the whole frame (see `canvas::canvas_view`).
    defer_live_stroke: bool,
    /// A live painting stroke started on the press (`canvas_view`): the drag egui recognises later,
    /// or the click, continues or ends it rather than starting another.
    press_stroke: bool,
    /// Position and pen pressure at the last stroke's endpoint: ⇧-click interpolates from them (#178, #2827).
    last_stroke_end: Option<(DocId, [f64; 3])>,
    /// Control+Alt-drag brush resize in progress (`brush_resize`, #231).
    pub(crate) brush_resize: Option<brush_resize::Resize>,
    /// A ⌘⌥⌃-click layer pick is in progress; its drag and release are swallowed (`quick_pick`).
    pub(crate) quick_pick: bool,
    /// The next tool `Down` is an Alt+right-drag that resizes the brush (#297). `tool_event`
    /// takes it on every event, so a press another handler consumes can't leave it set.
    pub(crate) brush_resize_armed: bool,
    /// This press began with ⌥ (Alt) held on a painting tool, so it samples colours instead of
    /// painting until it is released (`canvas::alt_eyedropper`, #417).
    pub(crate) alt_sampling: bool,
    /// This press began with ⌥ (Alt) held on the Mixer Brush, so it loaded paint from the canvas
    /// and paints nothing until it is released, even with ⌥ let go (`canvas::tool_event`).
    pub(crate) mixer_sampling: bool,
    /// Caps Lock toggled on, read from the OS each frame (`services.caps_lock`): painting tools
    /// show the precise crosshair whatever the cursor preference (#1758).
    pub caps_lock: bool,
    /// The first digit of a two-digit opacity typed on the number keys (`opacity_keys`, #352).
    pub(crate) opacity_keys: opacity_keys::Pending,
    control_rx: Option<Receiver<ControlRequest>>,
    /// `ui.screenshot` requests: bounded admission, a weak-slot callback per issuance, monotonic
    /// deadlines and a capture-time geometry epoch (see `screenshot.rs`).
    captures: screenshot::Captures,
    /// The custom Type tool's IME owner/generation/receipt tracker (`type_tool::sync_ime`).
    pub(crate) type_ime: type_tool::ImeState,
    /// A text input outside the app has the keyboard (on the web: a focused input, text area or
    /// editable element of the page, other than the app's own hidden input). Set by the shell
    /// each frame; single-key shortcuts never fire while it is (`keyboard_captured_by_text`).
    pub external_text_focus: bool,
    /// Control replies waiting for queued synthetic input to be processed.
    input_waiters: Vec<Sender<ControlResponse>>,
    /// Live (uncommitted) adjustment edit shown on canvas while a slider is dragged.
    pub live_adjust: Option<(photocraft_doc::LayerId, Value)>,
    /// Frames rendered (for tests and the status bar).
    pub frame: u64,
    /// The pointer rested on the notice stack last frame. Used to give a fresh auto-hide delay in
    /// the frame the pointer leaves, so a long stationary hover never counts as elapsed time
    /// (#2022); set by `notices::show`.
    pub(crate) notices_hovered: bool,
    /// The user's own fonts arriving (Type › Load Fonts…, store reads), see `user_fonts_ui`.
    pub(crate) user_fonts: user_fonts_ui::UserFonts,
    /// The low-memory warning's schedule and state (`memory_warning`).
    pub(crate) low_memory: memory_warning::Watch,
    /// Context resources have been registered for this app, either early or in its first logic pass.
    styled: bool,
    /// Whether the window uses an integrated (transparent) macOS title bar.
    pub integrated_titlebar: bool,
    /// Windows and Linux: the window has no OS decorations and the app's top bar is the title bar
    /// (caption buttons, window dragging and edge resizing, `titlebar`).
    pub custom_titlebar: bool,
    /// Last window title sent to the OS (`ViewportCommand::Title`, see `panels::sync_window_title`):
    /// sent again only when it changes, so idle frames don't spam the backend.
    last_window_title: String,
    /// The registered UI font definitions can be used in this pass.
    fonts_ready: bool,
    /// Screen rect of the main canvas last frame (for overlays and the navigator).
    pub last_canvas_rect: egui::Rect,
    /// Window › Arrange: the first document of the shown run of tiles, when there are more
    /// documents than tiles (`canvas::arranged_cells`).
    pub(crate) arrange_start: usize,
    /// Physical pixels per egui point of the canvas last frame (`ctx.pixels_per_point`, which
    /// folds in both the display scale and Interface › UI Scale). The canvas maps document pixels
    /// to physical pixels, so point-space geometry divides the view zoom by this (see
    /// [`Self::point_zoom`]).
    pub ppp: f32,
    /// The document area showing the active document's canvas last frame (not the tabs, the
    /// start screen or an opening file's card): files dropped here are placed as layers.
    pub(crate) drop_canvas_rect: Option<egui::Rect>,
    /// The document tab strip last frame: a drop there opens the file at the slot under it.
    pub(crate) tab_strip: Option<canvas::TabStrip>,
    /// Files dropped on the canvas still to place, one Free Transform at a time.
    pub(crate) drop_places: std::collections::VecDeque<file_open::DropPlace>,
    /// The document each of `ui.views` belongs to, as of the last [`Self::sync_views`].
    view_docs: Vec<DocId>,
    pub fps: f32,
    pub(crate) last_frame_time: f64,
    thumbs: HashMap<(photocraft_doc::LayerId, u8), (u64, egui::TextureHandle)>,
    /// Thumbnails rebuilt this frame: (frame, count, when the first started), for
    /// [`THUMBS_PER_FRAME`].
    thumb_frame: (u64, u32, f64),
    /// A transparent stand-in for a thumbnail not built yet.
    blank_thumb: Option<egui::TextureHandle>,
    /// The document area each layer thumbnail in `thumbs` frames (the canvas, or the layer's
    /// bounds with Clip Thumbnails to Layer Bounds; #4281).
    thumb_frames: HashMap<photocraft_doc::LayerId, photocraft_geom::Rect>,
    /// History snapshot thumbnails by (document, snapshot id): a snapshot never changes, so each
    /// is made once (`snapshot_thumb`, #2966).
    snapshot_thumbs: HashMap<(DocId, u64), egui::TextureHandle>,
    /// History snapshot thumbnails being composited a band per frame (`app::thumbs`).
    snapshot_bands: HashMap<(DocId, u64), app::SnapshotBands>,
    /// Snapshots whose live layer/mask keys were last used to prune thumbnail handles.
    thumb_documents: Vec<(DocId, std::sync::Weak<Document>)>,
    /// Content bounds cached per (key, revision): scanning a 36 MP layer every frame cost ~77 ms.
    bounds_cache: HashMap<u64, (u64, photocraft_geom::Rect)>,
    /// Downsampled proxy of the active document for live previews: (doc, revision, k, proxy).
    pub(crate) proxy: Option<(DocId, u64, u32, std::sync::Arc<Document>)>,
    /// Key of the preview currently uploaded to the GPU (doc, params hash).
    pub(crate) proxy_uploaded: Option<(DocId, u64)>,
    /// Selection outline cache: (doc, revision, segments).
    /// Live filter preview (proxy document with the filter applied).
    pub(crate) filter_preview: Option<filter_dialog::FilterPreview>,
    pub(crate) smart_filter_targets: smart_filter_dialog::Targets,
    #[cfg(any(not(target_arch = "wasm32"), target_feature = "atomics"))]
    filter_preview_worker: crate::dialogs::filter_preview_worker::Worker,
    /// Select › Color Range dialog preview (proxy document + mask / image textures).
    pub(crate) color_range: Option<color_range_ui::Preview>,
    /// Image › Adjustments dialog preview through a temporary clipped adjustment layer.
    pub(crate) adjust_preview: Option<adjust_preview::AdjustPreview>,
    /// The Properties panel's live adjustment-layer drag: its damage region and coverage
    /// (`adjust_preview::live_key`).
    pub(crate) live_adjust_preview: Option<adjust_preview::LiveAdjust>,
    /// Synthetic input events queued by automation (`ui.click`, `ui.key`, …), injected next frame.
    pub(crate) synthetic: Vec<egui::Event>,
    /// The one synthetic batch currently being delivered.
    ///
    /// eframe preserves input appended by `raw_input_hook` across hidden (`update_logic_only`)
    /// ticks, so draining another step every hidden tick would deliver several host iterations
    /// as one burst. At most one batch is ever in flight; the next step waits for a pass.
    synthetic_batch: Option<Vec<egui::Event>>,
    /// A pass consumed the batch but returned before handling input (fonts not ready): put the
    /// same events back on the next hook so the step is not lost. Cleared as soon as they are
    /// re-appended, so two hidden ticks cannot deliver the same step twice.
    synthetic_reinject: bool,
    /// Document/focus identity the batch was created for. A batch queued against one document is
    /// cancelled, not replayed, after the active document (including a switch away and back) or
    /// the focus changes; an edit in the same document does not cancel it.
    synthetic_snapshot: Option<SyntheticTarget>,
    /// True only while a frame is processing synthetic automation input. It
    /// makes shortcut- and dialog-triggered commands pass the same policy as
    /// direct control calls.
    pub(crate) automation_input: bool,
    /// How many `run_command` calls are on the stack. Only the outermost one writes the frame's
    /// command stage: a nested run (`file.save` → `layer.smartObjects.saveContents`,
    /// `actions.play` → its steps) is already inside the outer call's time.
    run_depth: u32,
    /// Action playbacks paused at a step dialog, by the token in that dialog's fields
    /// ([`actions::RESUME`]): what to play next and the automation gate it paused under.
    pub(crate) paused_playbacks: actions::PausedPlaybacks,
    /// The last AI command run through the missing-model gate (`ai_model_gate::on_job_failed`).
    pub(crate) ai_model_last: Option<String>,
    /// Levels/Curves histogram cache: (document, adjustment layer, revision it is valid for).
    pub(crate) tone_hist: Option<(DocId, photocraft_doc::LayerId, u64, std::sync::Arc<tone::Histograms>)>,
    /// Histogram panel: the document's histogram (`histogram_panel`).
    pub(crate) doc_hist: Option<histogram_panel::PanelHist>,
    /// Histogram panel: the histogram of the adjustment previewing on the canvas.
    pub(crate) doc_hist_preview: Option<histogram_panel::PanelHist>,
    /// The panel histogram being computed on a worker thread.
    pub(crate) hist_job: Option<histogram_panel::HistJob>,
    /// The (document, revision) an Uncached Refresh asked to count at cache level 1.
    pub(crate) hist_uncached: Option<(DocId, u64)>,
    /// Free Transform preview (document without the moving pixels + their texture).
    pub(crate) transform_preview: Option<transform_tool::TransformPreview>,
    /// The Free Transform box that closed while a canvas drawn in tiles still shows the document
    /// under it: it draws the layer there until the tiles show it (`transform_tool::hand_over`).
    pub(crate) transform_closed: Option<Box<(state::TransformSession, transform_tool::TransformPreview)>>,
    /// What the last box's preview and the document after it differ by (`transform_tool::damage`).
    pub(crate) transform_left: Option<transform_tool::Left>,
    /// Move-tool ⇧/⌥ drag state (move_mods).
    pub(crate) move_mods: move_mods::MoveDrag,
    /// Cached document for a modal text Style Options color preview.
    pub(crate) text_style_preview: Option<type_panels_ui::color_picker::Preview>,
    /// The run of arrow-key nudges that share one History state (nudge_bundle).
    pub(crate) nudge_bundle: nudge_bundle::NudgeBundle,
    /// Live Layer Style dialog preview: (key over revision + style fields, preview or validation error).
    pub(crate) style_preview: Option<(u64, Result<std::sync::Arc<Document>, String>)>,
    /// The canvas area the Layer Style previews changed (document, revision, area): what a switch
    /// between two previews, or back to the document, redraws ([`layer_style::switch_region`]).
    pub(crate) style_region: Option<(photocraft_doc::DocId, u64, photocraft_geom::Rect)>,
    /// When the Layer Style preview was last rebuilt, while a drag throttles it (ms).
    pub(crate) style_preview_at: f64,
    /// A pointer is down in the Layer Style dialog (a slider or dial drag): the preview throttles.
    pub(crate) style_dragging: bool,
    pub(crate) solid_fill_preview: Option<solid_fill_ui::Preview>,
    /// Live Pattern Fill dialog preview (pattern_fill_ui).
    pub(crate) pattern_fill_preview: Option<pattern_fill_ui::Preview>,
    /// Shape fill Color Picker preview (shape_fill_ui).
    pub(crate) shape_fill_preview: Option<shape_fill_ui::Preview>,
    /// Liquify dialog, Puppet Warp and Perspective Warp sessions (distort_ui).
    pub(crate) distort: distort_ui::Distort,
    /// Gradient tool live-mode drags and previews (gradient_ui).
    pub(crate) gradient: gradient_ui::LiveGradient,
    /// Filter › Camera Raw Filter dialog (camera_raw_ui).
    pub(crate) camera_raw: Option<camera_raw_ui::CameraRawDialog>,
    /// A raw file just opened interactively, waiting for the open-time Camera Raw dialog (shown
    /// on the next frame, which has the egui context).
    pub(crate) pending_raw_open: Option<camera_raw_ui::RawOpen>,
    /// The open-time re-develops (or their Camera Raw steps) running in the background, one per
    /// raw being opened.
    pub(crate) raw_redevelop: Vec<camera_raw_ui::Redevelop>,
    /// Filter › Adaptive Wide Angle dialog (wide_angle_ui).
    pub(crate) wide_angle: Option<wide_angle_ui::WideAngleDialog>,
    /// ⌘Z history of each open parameter dialog (edit_history).
    pub(crate) dialog_edits: edit_history::DialogEdits,
    /// The filter a "Rasterize?" prompt answered for, run after the dialog closes, where the
    /// egui context is available again (rasterize_prompt).
    pub(crate) pending_after_prompt: Option<(String, serde_json::Value)>,
    /// Last mirrored or imported OS image; this can predate the current internal copy.
    os_clip_sig: Option<u64>,
    /// The session copy, if any, need not track the OS clipboard. An older OS signature is kept
    /// to recognize unchanged system contents when exporting a newer copy failed or was disabled.
    clip_unmirrored: bool,
    /// The session clipboard currently holds an image imported from the OS clipboard: it has no
    /// original position, so Paste centres it (see `menus` "edit.paste").
    pub(crate) clip_external: bool,
    /// The OS clipboard was already read for the paste in flight (Edit › Paste positions it first),
    /// so `run` doesn't read it a second time.
    pub(crate) clip_read_for_paste: bool,
    /// A paste waiting for an asynchronous read of the OS clipboard ([`ClipboardRefreshFn`]):
    /// the command and its params, run again by [`Self::resume_clipboard_paste`].
    clip_waiting: Option<(String, Value)>,
    /// Commands and control requests waiting for code that hasn't loaded yet ([`code_gate`]).
    pub(crate) code_waiting: code_gate::Waiting,
    /// Pointer position over the canvas (document px), for the Info panel and status bar.
    pub(crate) hover_doc: Option<[f64; 2]>,
    /// Layer hovered in the Layers panel, outlined on the canvas.
    pub(crate) hover_layer: Option<photocraft_doc::LayerId>,
    /// Layer hovered on the canvas, highlighted in the Layers panel.
    pub(crate) canvas_hover_layer: Option<photocraft_doc::LayerId>,
    pub(crate) clone_preview: Option<crate::canvas::ClonePreviewCache>,
    /// Info panel sample cache: ((x, y, revision, Sample Size), composite RGBA).
    info_sample: Option<(InfoSampleKey, [f32; 4])>,
    /// Guide being dragged (from a ruler or with the Move tool).
    pub(crate) guide_drag: Option<rulers::GuideDrag>,
    /// Move tool marquee selecting layers (`move_box`).
    pub(crate) layer_box: Option<move_box::LayerBox>,
    /// Crop tool gesture in progress (see `crop_ui`).
    pub(crate) crop: crop_ui::CropState,
    /// Perspective Crop tool gesture and clicked corners (see `perspective_crop_ui`).
    pub(crate) pcrop: perspective_crop_ui::PerspectiveCrop,
    /// Type tool layout cache: ((doc, revision, layer), layout).
    pub(crate) type_layout: Option<((u64, u64, u64), std::sync::Arc<photocraft_text::TextLayout>)>,
    pub(crate) type_transform_preview: Option<type_transform::Preview>,
    /// Type tool multi-click counter (double: word, triple: line, quadruple: paragraph, quintuple: all).
    pub(crate) type_clicks: Option<(u64, u32)>,
    /// A font hovered in the Type tool's font picker, shown live (`type_font_preview`).
    pub(crate) type_font_preview: Option<type_font_preview::TypeFontPreview>,
    /// Bubble Type: the style a click just used, where (document px) and since when (s; < 0: the
    /// next frame starts the clock), shown by the cursor (`bubble_type_ui`).
    pub(crate) bubble_flash: Option<(String, [f64; 2], f64)>,
    /// A new bubble text whose size follows the page: fitted to its balloon when it's done.
    pub(crate) bubble_autofit: Option<u64>,
    /// The press under way ended a text (Bubble Type): only a drag from it starts another.
    pub(crate) bubble_press_committed: bool,
    /// Remove with AI: a run waiting for its first-use model download (`remove_ai_ui`).
    pub(crate) remove_ai: remove_ai_ui::Pending,
    /// Bubbles clicked while one was being cleaned ([`tools::bubble_text_ui::click`]).
    pub(crate) bubble_clicks: std::collections::VecDeque<(DocId, serde_json::Value)>,
    /// Window › Font Projects and the font menus' project sections (`font_projects_ui`).
    pub(crate) font_projects: font_projects_ui::State,
    /// File › Export › Export Open Documents as ZIP… (`zip_export_ui`).
    pub(crate) zip_export: zip_export_ui::State,
    /// The AI progress card (`ai_progress`).
    pub(crate) ai_progress: ai_progress::State,
    /// Documents whose missing fonts wait for served fonts, `fonts.preload` requests, and the
    /// host's missing-fonts notice setting and events (`user_fonts_ui`).
    pub font_checks: user_fonts_ui::FontChecks,
    /// `editor.showDocument`, `document.prewarm` and the GPU memory budget (`doc_switch`).
    pub(crate) doc_switch: doc_switch::DocSwitch,
    /// Channel thumbnails for one document snapshot; view-only revisions reuse their pixels.
    channel_thumbs: Option<app::ChannelThumbs>,
    /// Channels panel overlays / channel views drawn over the canvas, per document id.
    pub(crate) channel_views: HashMap<u64, channel_view::Cache>,
    /// Selection outline keyed by (document, mask identity × step × visible region).
    pub(crate) outline_cache: Option<(DocId, u64, std::sync::Arc<Vec<outline::Segment>>)>,
    /// The outline being traced off the window's thread, and the selection the cached one is of.
    pub(crate) outline_job: Option<outline::Tracing>,
    pub(crate) outline_of: u64,
    /// GPU canvas renderer, when running on the wgpu backend (see [`Self::set_wgpu`]). Dropped
    /// for the rest of the session when the device is lost (see `gpu_status`).
    gpu: Option<gpu_canvas::GpuCanvas>,
    /// The device the window itself draws with, and its health flag: the GPU canvas's, or one
    /// watched for the CPU canvas (see `gpu_status::check_window`).
    window_device: Option<(eframe::wgpu::Device, photocraft_gpu::DeviceHealth)>,
    /// That device was lost: frames draw nothing and the app closes once its work is saved (#3438).
    window_lost: bool,
    /// The GPU canvas's slow pipelines were reported (`gpu_status::warm_up`).
    pub(crate) gpu_slow_noted: bool,
    /// When (in `egui::InputState::time`) to try saving unsaved work for recovery again after a
    /// failed attempt; the app closes only once it succeeded.
    window_recovery_retry: Option<f64>,
    /// The render state the GPU canvas was built on, kept after it is dropped so Retry GPU can
    /// build a new one on the same device (see `gpu_status::choose_recovery`, #6577).
    gpu_render_state: Option<eframe::egui_wgpu::RenderState>,
    /// Why the GPU canvas was dropped (see `gpu_status::fall_back`).
    gpu_fault: Option<photocraft_gpu::Fault>,
    /// Out-of-memory errors this session after which the GPU canvas was rebuilt by itself (#6564).
    gpu_oom_retries: u32,
    /// Run once the first frames have rendered (see [`Self::on_started`]).
    started: Option<gpu_status::StartedHook>,
    /// Frame and canvas-upload timings (exposed via `ui.inspect`).
    pub perf: gpu_canvas::Perf,
    /// Work counters (thumbnails, rows, panel recomputes): see `perf_counters`.
    pub perf_counters: perf_counters::PerfCounters,
    /// The chrome's last shapes, repainted during canvas gestures (`chrome_freeze`).
    pub(crate) chrome_freeze: chrome_freeze::State,
    /// The CPU canvas drew this Move drag (document, revision) from its split composites on this
    /// frame (`move_cpu`): the next frames' preview needn't shift the full-resolution layers.
    pub(crate) cpu_move_split: Option<(DocId, u64, u64)>,
    /// A Move drag the canvas showed at its last offset was committed (document, the moving
    /// layers, the offset): the CPU canvas rebases its split on the result
    /// (`move_cpu::Split::rebase`) instead of compositing the release's area again.
    pub(crate) cpu_released: Option<(DocId, Vec<photocraft_doc::LayerId>, (i32, i32))>,
    /// Per-frame stroke timings for latency reports (`PHOTOCRAFT_STROKE_TRACE`, see `stroke_trace`).
    pub stroke_trace: stroke_trace::StrokeTrace,
    /// Why each document's view is drawn on the CPU, and the history of changes (`render_path`).
    pub render_path: render_path::RenderPath,
    /// The last slow frames and their stages (`perf.slowFrames`, see `frame_stages`).
    pub slow_frames: frame_stages::SlowFrames,
    /// The last minute of frames and input, for Help › System Info ([`perf_window`]).
    pub perf_window: perf_window::PerfWindow,
    /// Preferences, autosave and snapping runtime state (see `prefs_ui`, `snap_ui`).
    pub(crate) prefs_rt: prefs_ui::Runtime,
    pub(crate) updates_rt: updates_ui::Runtime,
    /// Crash rescue: the recovery dialog and what the shell is asked (see `recovery_ui`).
    pub(crate) recovery: recovery_ui::RecoveryState,
    /// The last command run and when (`gpu_canvas::now_ms`), for freeze reports
    /// ([`Self::freeze_context`]).
    last_command: Option<(String, f64)>,
    /// Press events that have reached the tool state machine (`canvas::press_watch`).
    pub(crate) tool_downs: u64,
    /// The last command run or tool picked, however long ago (freeze reports' `action`).
    last_action: Option<String>,
    /// The tool when [`Self::last_action`] last looked: a switch is an action too.
    action_tool: Option<state::Tool>,
    /// Close, Revert or Exit parked behind the unsaved-changes prompt (see `discard_ui`).
    pub(crate) discard: Option<discard_ui::Prompt>,
    /// File › Save All in progress (see `save_all`).
    pub(crate) save_all: Option<save_all::Run>,
    /// The Open or Save dialog in progress, and the action waiting on it (see `file_dialog`).
    pub(crate) file_dialog: Option<file_dialog::Pending>,
    /// A Save As to a layered TIFF parked behind the TIFF Options prompt (see `tiff_options_ui`).
    pub(crate) tiff_options: Option<tiff_options_ui::Prompt>,
    /// A Save As to a file that can't keep the document, parked behind its question (see
    /// `flat_copy_ui`).
    pub(crate) flat_copy: Option<flat_copy_ui::Prompt>,
    /// A PSD save that would lose the layers (Indexed, Bitmap, Multichannel), waiting on the
    /// answer (see `psd_mode_ui`).
    pub(crate) psd_mode: Option<psd_mode_ui::Prompt>,
    /// A File › Save of a flat file waiting on the answer (see `save_original_ui`).
    pub(crate) save_original: Option<save_original_ui::Prompt>,
    /// Pages in other tabs put to sleep and woken (see `page_sleep`).
    pub(crate) page_sleep: page_sleep::PageSleep,
    /// The path of the save confirmed there, so no notice repeats it. It lasts through the file's
    /// own options (Targa, DDS, JPEG), which can follow the question.
    pub(crate) flat_copy_confirmed: Option<String>,
    /// Documents whose last save was a copy that left content behind, for the close prompt.
    pub(crate) flat_copy_docs: std::collections::HashSet<photocraft_doc::DocId>,
    /// Such copies still being written: they count once the file is.
    pub(crate) flat_copy_saves: std::collections::HashSet<(photocraft_doc::DocId, String)>,
    /// Where each document was last saved or exported to through a dialog (#1826): its next Save
    /// As or export dialog starts there rather than beside the document. Session-only.
    pub(crate) save_dirs: HashMap<photocraft_doc::DocId, std::path::PathBuf>,
    /// Each document's own file as it was when the document was opened from it or saved to it
    /// (see [`FileStamp`]).
    pub(crate) disk_stamps: HashMap<photocraft_doc::DocId, (String, FileStamp)>,
    /// The next background save stops ([`disk_change_prompt::CHANGED`]) unless its file still
    /// looks like this.
    pub(crate) expected_stamp: Option<FileStamp>,
    /// How the file a background save just wrote looks, read on its worker.
    pub(crate) written_stamp: Option<(String, FileStamp)>,
    /// A save to an RGB Targa parked behind the Targa Options prompt (see `targa_options_ui`).
    pub(crate) targa_options: Option<targa_options_ui::Prompt>,
    /// A save to a JPEG parked behind the JPEG Options prompt (see `jpeg_options_ui`).
    pub(crate) jpeg_options: Option<jpeg_options_ui::Prompt>,
    /// A save to a DDS texture parked behind the DDS Options prompt (see `dds_options_ui`).
    pub(crate) dds_options: Option<dds_options_ui::Prompt>,
    /// Files read but not opened yet: the first waits on its profile prompt, the rest behind it
    /// (see `open_prompt`).
    pub(crate) held_opens: std::collections::VecDeque<open_prompt::Held>,
    /// Set once the user has agreed to quit, so the resulting close request goes through.
    pub(crate) allow_close: bool,
    /// Pen pressure/tilt from the platform (see `stylus`).
    pub stylus: stylus::Stylus,
    control_click: control_click::ControlClick,
    /// What each finger on a touch screen is for (touch_input.rs).
    pub touch: touch_input::TouchInput,
    /// Four fingers tapped: the interface is hidden, canvas only (touch_ui.rs).
    pub ui_hidden: bool,
    /// Run long commands and file opens as background jobs with progress and Cancel (#210; see
    /// `jobs_ui`). The desktop app turns it on; off (the default), everything runs inline as
    /// before, which tests and scripts rely on.
    pub background_jobs: bool,
    /// A host's widgets over the canvas that let the wheel through to it.
    pub wheel_over: Vec<egui::Rect>,
    /// Open picked and dropped PSD/PSB files a step at a time between frames, their merged image
    /// shown meanwhile, instead of inline (the single-threaded browser build, where
    /// [`Self::background_jobs`] is off: an open would otherwise hold the page until done).
    pub stepped_opens: bool,
    /// Shortest time between frames (ms), or `None` for no cap. A present mode that doesn't wait
    /// for the display (Low-Latency Drawing) would otherwise redraw as fast as it can while
    /// anything keeps requesting repaints (a drag hovering, autoscroll, Liquify held still).
    /// After #4472 (astigmata).
    pub min_frame_ms: Option<f64>,
    last_frame_start_ms: f64,
    /// Background job bookkeeping: opening tabs, control replies waiting on a job.
    pub jobs: jobs_ui::JobsUi,
    #[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
    live_tokens: theme::live::LiveTokens,
}

/// The state a synthetic input batch was queued for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SyntheticTarget {
    document: Option<screenshot::DocumentId>,
    focus: Option<egui::Id>,
}

impl SyntheticTarget {
    /// The document must be the same one in the same activation (a switch away and back is a
    /// change); its revision is attribution only, so an edit does not cancel a queued step.
    fn matches(self, other: Self) -> bool {
        self.focus == other.focus
            && match (self.document, other.document) {
                (Some(a), Some(b)) => a.same_activation(b),
                (None, None) => true,
                _ => false,
            }
    }
}

#[cfg(test)]
mod lifecycle_tests;

#[cfg(test)]
mod screenshot_tests;

#[cfg(test)]
mod bubble_text_ui_tests;
#[cfg(test)]
mod doc_switch_tests;
#[cfg(test)]
mod crop_gpu_tests;
#[cfg(test)]
mod move_drag_gpu_tests;
#[cfg(test)]
mod move_repeat_tests;
#[cfg(test)]
mod cpu_edit_perf_tests;
#[cfg(test)]
mod memory_budget_tests;
#[cfg(test)]
mod move_first_frames_tests;
#[cfg(test)]
mod navigator_gpu_tests;
#[cfg(test)]
mod type_drag_gpu_tests;
#[cfg(test)]
mod type_keystroke_tests;
#[cfg(test)]
mod close_and_job_tests;
#[cfg(test)]
mod clean_undo_bubble_tests;
#[cfg(test)]
mod text_select_drag_tests;
#[cfg(test)]
mod nonmodal_bar_tests;
#[cfg(test)]
mod mobile_menu_tests;
#[cfg(test)]
mod phone_dialog_tests;
#[cfg(test)]
mod phone_polish_tests;
#[cfg(test)]
mod phone_select_tests;
#[cfg(test)]
mod tool_cycle_tests;
#[cfg(test)]
mod zip_export_ui_tests;

#[cfg(test)]
mod color_swatch_tests;

#[cfg(test)]
mod profile_open_tests;

#[cfg(test)]
mod profile_prompt_tests;

#[cfg(test)]
mod input_tests;

#[cfg(test)]
mod empty_workspace_tests;

#[cfg(test)]
mod pen_variants_tests;

#[cfg(test)]
mod color_replacement_tests;
#[cfg(test)]
mod layer_shortcut_tests;
#[cfg(test)]
mod live_retouch_tests;
#[cfg(test)]
mod pencil_tests;
#[cfg(test)]
mod tool_options_theme_tests;
#[cfg(test)]
mod tool_shortcut_tests;

#[cfg(test)]
mod pixel_aspect_tests;

#[cfg(test)]
mod retouch_live_tests;

#[cfg(test)]
mod transform_fx_tests;

#[cfg(test)]
mod layer_props_ui_tests;
#[cfg(test)]
mod notice_text_tests;
#[cfg(test)]
mod transform_switch_tests;
#[cfg(test)]
mod transform_undo_tests;
#[cfg(test)]
mod free_transform_frames_tests;

#[cfg(test)]
mod transform_type_tests;

#[cfg(test)]
mod transform_several_tests;

#[cfg(test)]
mod psd_open_tests;
#[cfg(test)]
mod save_identity_tests;

#[cfg(test)]
mod move_auto_select_tests;

#[cfg(test)]
mod new_group_button_tests;

#[cfg(test)]
mod color_panel_tests;
#[cfg(test)]
mod color_tab_theme_tests;

#[cfg(test)]
mod new_layer_button_tests;

#[cfg(test)]
mod smart_filter_rows_tests;

#[cfg(test)]
mod blur_pins_tests;

#[cfg(test)]
mod move_outline_tests;

#[cfg(test)]
mod layer_thumb_bounds_tests;
#[cfg(test)]
mod mask_thumb_refresh_tests;

#[cfg(test)]
mod new_doc_remember_tests;

#[cfg(test)]
mod hidden_layer_tests;

#[cfg(test)]
mod blend_dropdown_keys_tests;

#[cfg(test)]
mod warp_text_dialog_tests;

#[cfg(test)]
mod blend_dropdown_wheel_tests;
#[cfg(test)]
mod paths_scroll_tests;

#[cfg(test)]
mod options_bar_mode_wheel_tests;

#[cfg(test)]
mod field_wheel_app_tests;

#[cfg(test)]
mod dropdown_press_tests;

#[cfg(test)]
mod marquee_tests;

#[cfg(test)]
mod guide_cursor_tests;

#[cfg(test)]
mod canvas_menu_tests;
#[cfg(test)]
mod viewport_pages_gpu_tests;

#[cfg(test)]
mod nudge_bundle_tests;

#[cfg(test)]
mod caps_lock_tests;

#[cfg(test)]
mod view_sync_tests;

#[cfg(test)]
mod stamp_tests;

#[cfg(test)]
mod shortcut_parity_tests;

#[cfg(test)]
mod alt_click_tests;
#[cfg(test)]
mod status_bar_tests;
#[cfg(test)]
mod stroke_timing_tests;

#[cfg(test)]
mod polygon_lasso_tests;

#[cfg(test)]
mod window_frame_tests;

#[cfg(test)]
mod browse_field_tests;
#[cfg(test)]
mod options_hit_area_tests;
#[cfg(test)]
mod select_and_mask_button_tests;
