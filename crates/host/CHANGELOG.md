# capishot-host changelog

Every change to the stable API is listed here with the commit to pin. Breaking changes are under
**Breaking** and bump `API_VERSION`. Experimental items (`live`, `Host::session`,
`Host::session_mut`, `unstable`, `view::CapishotView::app`/`app_mut`/`with_services`/`control`)
may change in any commit; their changes are listed under **Experimental**. A change to the
`[patch]` pins (README.md) is listed too: copy the blocks again when you move the pin.

## API_VERSION 1, changes (Align for a text that runs over its bubble)

- `typer.align` without a selection looks for the bubble under the text's middle and beside its
  other sides too, not only left of it: a text wider than its bubble, or half out of it, is centred
  instead of refused. Where there is no bubble the error is always `noBubble` (it could be
  `smallSelection` or `noSelection`, with nothing selected).

## API_VERSION 1, additions (a whole page or one still filling in; Capikoma requests 29 and 30)

- `view::ViewOutput::complete` and `view::TileOutput::complete`: the document is drawn wherever the
  view (or the tile) shows it. False without a drawn document, and while a page fills in from blank
  over some frames (just opened, or its size changed): keep your own picture of it over the canvas
  until it is true.
- `type.edit` with the text a layer already says answers `info` and changes nothing: no redraw of
  the layer, no history step.
- `edit.removeAi`, `edit.inpaintAi` and `paint.remove` without `layer`, on a layer that holds no
  pixels (a text, a group, an adjustment), work on the page under it: the nearest pixel layer that
  is shown, unlocked and has something there. They refused before. The active layer stays. With
  strokes on a pixel layer that is blank there, over others that aren't, they fill from what is
  seen, into that layer (before: `{"changed": false}`).
- `edit.removeBubbleText` takes the faint light edge a scan leaves around letters, and a white
  outline of theirs, with the letters: grey balloons kept their ghost.
- On Direct3D 12 the canvas composites on the GPU: the driver's compiler refused the shader that
  draws several layers in a pass, it was asked again on every edit, and the CPU drew the page. A
  pipeline a driver refuses is now asked for once, and none is built on a frame.
- Manga LaMa on wgpu goes back to the GPU when it is loaded again. After the model had been let go
  once (`release`, or a minute idle in the app) every later run was on the CPU.
- Centred type in a path (`type.createInBubble`, an `inPath` with `"vertical": "center"`): its
  lines share one axis. In a balloon that leans, each stood in the balloon's middle at its own
  height, as a staircase. Lines without room for that are broken again about the axis when the text
  still fits. A text already on the page changes the next time it is laid out (an edit).
- Feature `avif` (off by default): AVIF pages open and are written, in pure Rust. Sites often serve
  them under a `.jpg` name; the content decides, not the name.
- In the view, what a tool refuses (a locked or hidden layer, a brush on a text) shows as a notice
  in the editor's language, with the button that solves it when there is one, where the other
  notices show (`ViewOptions::dialogs`). Command errors through the API are as they were.

## API_VERSION 1, behaviour (Move drags never loop, bounded GPU waits, AI on 2 cores)

- No API change. A Move drag whose cache, made ahead at another level, couldn't draw the view no
  longer redraws the page in a loop that never ends (0.13.33-0.13.34: the window froze, then
  Windows closed the app, on an RTX 3060 Ti): the cache made ahead is made at the level drags
  draw at, a drag's preview falls back to a moved copy once for the rest of the drag, and a frame
  retries at most once. The drag cache no longer uses GPU timestamp queries. A wait for queued GPU
  work never lasts more than 3 s; past it the GPU is no longer used (the CPU draws).
- AI jobs on the CPU (Manga LaMa, the text mask, upscaling) leave one core to the window on
  machines with 2 cores, and only there.

## API_VERSION 1, behaviour (effect maps within budget, compositor made ahead)

- No API change. The GPU compositor builds layer-effect maps only for the layers a render draws,
  and keeps them within its memory budget (`set_memory_budget`: a quarter for caches, now three
  quarters of that for effect maps): over it, what only rebuilding needs goes first, the maps that
  draw last. A refresh composites what the view shows in its frame and the margin around it in
  pieces over the next frames.
- **Experimental**: `photocraft_ui_egui::gpu_canvas::build_pipelines_ahead(true)` before a view
  is made: its compositor and every pipeline are built on a worker thread (natively), the CPU
  compositor drawing until they are. Off by default.
- The CPU canvas draws a Move drag's release from the drag's split, composited exactly once the
  edits pause.

## API_VERSION 1, behaviour (no frame mixes states of a page)

- No API change. The canvas never shows part of what the view shows at an older state of the
  document than the rest: only a page shown for the first time fills from blank in pieces
  (request 19); an edit, a Move drag frame, a pan into a region an edit left for later, a kept
  view restored (`apply_view` after `prewarm_view`, request 17/18: what the prewarm had not
  drawn yet is drawn in that frame) and a page shown again after its canvas was let go are drawn
  whole in their frame.
- A Move drag of a Smart Object, a type layer or a plain group draws it from its pixels already
  on the GPU at the offset each frame (no copy per frame).
- A Move drag's frames come from images made ahead while the Move tool rests on the page (the
  layers below, the moving layer alone, the layers above over black and over white, at the view's
  resolution, within the canvas budget): one draw per frame on the GPU canvas, 8-bit blits on the
  CPU canvas, the first frame like the others. The frame of a Move pointer event shows the layers
  at that event (no frame behind the pointer).
- Layers with effects, type and smart objects with smart filters are kept as images for a drag
  (not drawn again per frame or per build); the cache is rebased when a drag ends, so the release
  and a drag of the same layer again draw from it. A drag that starts before it is ready draws
  whole frames at the view's resolution (0.13.32 drew them, and the release, at a lower
  resolution: the whole page blurred during drags and for seconds after); a Move drag and its
  release composite at the level the view samples, never coarser.

## API_VERSION 1, additions (opening big pages off the frame, Capikoma request 19)

- `Host::start_open_rgba(width, height, rgba: Vec<u8>, opts)`: `open_rgba` as a job (tightly
  packed rows, moved in), with `start_open`'s result.
- `Host::open_snapshot(&Snapshot, opts) -> Opened`: a document built by another `Host` (another
  thread) opened here without encoding; pixels shared until either side edits them.
- `Host::top_layers(document) -> Vec<TopLayer {id, name, kind, visible, children}>`: the top
  level only. `DocumentInfo::revision` (in `documents()`) already tells whether anything changed.
- The first frame of a document shown (or prewarmed) on the CPU compositor draws what the view
  shows in pieces for about 24 ms and the rest over the next frames, instead of the whole page in
  one frame; `document.prewarm` reports ready once the view's part is drawn.

## API_VERSION 1, additions (named view switches in one frame, Capikoma request 17)

- `Host::prewarm_view(document, name)` and `CapishotView::prewarm_view(document, name)` (returns
  the token of its `ViewEvent::Reply`: `{id, name, ready, frames, ms, reason?}`): draw a named view
  ahead, a slice per frame, so `Host::apply_view` (`document.views.apply`) then shows it in one
  frame. `ViewHooks::prewarm_view` has a default (does nothing): hosts with their own hooks keep
  compiling.
- Without asking, the GPU canvas keeps the canvas of a view it showed before (a GPU copy, within
  the canvas budget and `set_memory_budget`, at most 4 per document, dropped by any other edit):
  switching back to it takes one frame instead of redrawing the changed area.

## API_VERSION 1, additions (Move tool Auto-Select)

- `view::MoveTarget::{Layer, Group}` (`as_str`), `ViewOptions::{move_target, move_auto_select}`: the
  Move tool's Auto-Select from the host, applied when they change; `None` (default) leaves them as
  the editor has them. Build `ViewOptions` with `..Default::default()`.
- `CapishotView::control("ui.set", ..)` (experimental) takes `moveTarget` (`"layer"` or `"group"`)
  and `moveAutoSelect` (bool); `ui.inspect` reports them under `toolOptions`.

## API_VERSION 1, fixes (panes on one device)

- `CapishotView::set_camera` and `set_show_camera`'s `DocumentCamera::{At, Keep}` after `Host::show`
  (or `Host::close`, `Host::open`) moved another document's view: the view now catches up with the
  session as it is lent, before any queued request runs. A workaround that calls
  `embed::set_camera` before `Host::show` keeps working and can go.
- Several `CapishotView`s on one wgpu device no longer blank each other: each canvas has its own GPU
  resources, freed when the view drops. See README › Several editors on one device.
- **Experimental**: `PhotocraftApp::{gpu_canvas, sync_views_if_moved}`; `embed::camera` and
  `embed::set_camera` read the index as the session's document even before the frame's sync.

## API_VERSION 1, additions (tiles)

- `CapishotView::ui_tiles` and `CapishotEditor::ui_tiles`, `view::{Tile, TileOutput, TilesOutput,
  TileCamera, MAX_TILES}`: one canvas per rect, the active document's first plain tile live.
- `Tile::with_view`: one document as several named views, each composited on its own; the layers'
  visibility, the revision and the history stay as they are. Each named view holds a display texture
  (README › Tiles); `editor.setMemoryBudget` counts them.
- `ViewOptions::tile_camera` (`TileCamera::Shared` by default): build `ViewOptions` with
  `..Default::default()`.
- **Experimental**: `embed::{tiles_frame, tiles_rect, EmbedTile, TileDrawn, TileCamera, MAX_TILES}`,
  `photocraft_engine::doc_views_cmds::{view_document, view_signature}`.

## API_VERSION 1, additions (font aliases)

- `fonts::FontFile {name, bytes, aliases}` (`new`, `with_aliases`, `From<(String, Vec<u8>)>`,
  `From<(&str, Vec<u8>)>`), `fonts::register_file`, `fonts::{MAX_FONT_ALIASES,
  MAX_FONT_ALIAS_CHARS}`: a font file answers to other names, until it is unregistered.
- `Host::add_fonts` and `Host::add_document_fonts` take `Vec<impl Into<FontFile>>`: `(name, bytes)`
  calls compile as they are; an untyped empty `vec![]` needs a type.
- `RegisteredFont::aliases`. `fonts_ready`, `request_missing_fonts`, `Event::FontsReady` and
  `Opened::missing_fonts` count an alias as a family; so does a PostScript name given as an alias.

## API_VERSION 1, additions (full mode)

- `view::Mode::{Embedded, Full}`, `CapishotView::{set_mode, mode}`, `CapishotEditor::{set_mode,
  mode}`, `ViewOptions::{mode, full_theme}`, `view::FullTheme`: Capishot's whole interface in the
  widget's rect, on the same open documents. Feature `full` (default).
- `ViewEvent::{Window, FileDialog, WriteFile, OpenUrl, DocumentReady}`, `view::{WindowRequest,
  FileDialog, FileRequest}`. `ViewOptions` gained fields: build it with `..Default::default()`.
- `Keys::{deny, allow_only, filter, routing}` and `Shortcut` (with `Shortcut::opacity_digits`).
- `CameraChange::ZoomBy`; `CapishotView::raw_input_hook` (optional, pinch and touch).
- `Host::{open_rgba, put_rgba, add_rgba}`, `RgbaImage`, `PutRgba`, `AddRgba`: raw pixels, no PNG or base64.
- `Host::add_document_fonts`, `Event::FontsReady`.
- Features `full`, `camera-raw`, `exr`, `heif`, `all-catalogs`.
- `ViewOptions::rulers` applies when it changes, no longer every frame: the person's View ›
  Rulers stays.
- Native `ai-native`: a request with `allowDownload` now fetches missing weights from
  `AiConfig::models_url` (it failed with "weights not found" without trying).

## API_VERSION 1 (first release)

- `Host`: `execute`, `execute_with`, `execute_request`, `commands`; jobs (`start`, `job`, `jobs`,
  `cancel`, native `wait`); `poll`, `subscribe`, `unsubscribe`, `events`; documents (`documents`,
  `active_document`, `open`, `start_open`, `show`, `prewarm`, `close`, `save`, `save_psd`,
  `start_save`, `take_saved`, `inspect`); pixels (`get_pixels`, `put_pixels`); `batch`, `undo`,
  `redo`, `begin_group`, `end_group`, `group`, `in_group`; views (`views`, `define_view`,
  `apply_view`); tools (`tool`, `set_tool`); `set_view_hooks` / `ViewHooks`.
- Files: `OpenOptions`, `Opened`, `SaveFormat`, `SaveOptions`, `Saved`, `files::MAX_FILE_BYTES` (`u64`).
- Rendering: `Host::render`, `Host::snapshot`, `render::{RenderOptions, Rgba, Snapshot}`.
- Fonts: `Host::{add_fonts, fonts_ready, request_missing_fonts, pending_font_layers,
  refresh_fonts, layout_digest}`; `fonts::{register, unregister, check, families,
  family_status, use_system_fonts, FontProvider}`.
- AI: `Host::{install_ai, uninstall_ai, ai_availability, prepare_remove_ai, ai_model_status,
  download_ai_model}`; `ai::{AiConfig, AiDevice, AiAvailability, Readiness, RemoveAi, InpaintAi,
  RemoveBubbleText, UpscaleAi, AiReply}` and the command id constants. Features `ai-native`,
  `ai-web`.
- Widget (feature `view`, default): `view::{CapishotView, CapishotEditor, ViewOptions,
  ViewOutput, ViewEvent, CanvasTransform, Overlay, HostTheme, DocumentCamera}`.
- `Event` (serialises as the web embed's events), `Origin`, `JobEnd`, `Error`, ids
  (`DocumentId`, `LayerId`, `LayerUid`, `JobHandle`) and the option/result structs.
- **Experimental**: `live` (`Op`, `Envelope`, `Applied`; `Host::live_start`, `live_stop`,
  `is_live`, `live_apply`, `live_take_local`, `layer_uid`).
- Pins: egui `storytold/egui@6d518fc`, winit `storytold/winit@a517b38`, `egui-wgpu` from this
  repository's `vendor/egui-wgpu`.
