//! # photocraft-io
//!
//! Import and export between [`photocraft_doc::Document`] and files:
//!
//! * PSD / PSB (detected by the `8BPS` signature) via `photocraft-psd`, with
//!   fidelity levels 1–3 (raster layers, masks, blend/opacity/fill,
//!   visibility, names, groups, clipping, adjustment and fill layers).
//!   Every layer keeps its unmodelled tagged blocks in `Layer::psd_blocks`
//!   (vector masks, blending options, original adjustment/fill blocks, text
//!   and smart-object data) and re-export writes them back; text, shape and
//!   smart-object layers also keep their pixels as the cached raster, and fill
//!   layers keep Photoshop's rendering in `Layer::fill_cache`.
//! * Camera raws (DNG, CR2, uncompressed / lossless TIFF-EP raws) via
//!   `photocraft-raw`, developed into a 16-bit ProPhoto RGB "Background"
//!   layer; unsupported raw variants fall back to the embedded JPEG preview.
//! * Layered TIFFs (Photoshop layer data in tags 37724 and 34377) open with their
//!   layers through the PSD path and are written back the same way; see `tiff_layers`.
//! * Paint.NET PDN3 documents open as editable bitmap layers (import only).
//! * OpenRaster (`.ora`) documents open and save with their layers, groups, blend modes,
//!   opacity and visibility; see `ora`.
//! * Krita (`.kra`, `.krz`) documents open with their paint layers, groups and transparency
//!   masks (import only); see `kra`.
//! * GIMP XCF (`.xcf`, `.xcf.gz`) documents open with their layers, groups, masks, blend modes,
//!   channels and selection, read only; see `xcf`.
//! * Affinity documents (`.af`, `.afdesign`, `.afphoto`, `.afpub`) open natively
//!   with no source save path, what isn't imported listed in the warnings; a file
//!   whose native data can't be read opens as its embedded preview; see `affinity`.
//! * Every other format goes through `photocraft-codecs` as a single layer
//!   (depth and Gray/RGB/CMYK model preserved): a locked "Background" when the
//!   image is opaque, a normal "Layer 0" when it has transparency.
//!
//! Exports to PSD render the merged composite with psd-compiler (8-bit RGB; see [`psdc`]) or
//! `photocraft_compose::flatten`; flat exports report what is lost.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod abr_map;
mod adjust_map;
pub mod affinity;
pub mod annotations_map;
pub mod asl_map;
pub mod blocks;
pub mod camera_raw_xmp;
mod channel_map;
pub mod comps_map;
pub mod doc_path;
pub mod effects_map;
pub mod export_estimate;
pub mod exr_parts;
mod flat;
mod gradient_bake;
pub mod guides_map;
pub use gradient_bake::{Method as GradientMethod, bake as bake_gradient};
mod duotone_map;
mod kra;
pub mod linked;
mod multichannel_map;
mod ora;
mod palette_map;
pub use ora::losses as ora_losses;
pub mod pattern_map;
mod pcraft_cache;
mod psd_cache;
pub mod pdf;
mod pdn;
mod perspective_type;
mod type_language;
pub use pcraft_cache::PcraftExportCache;
pub use psd_cache::{PsdCacheStats, PsdExportCache};
pub mod pixels;
mod psd_export;
mod psd_import;
pub mod psd_thumbnail;
pub mod psdc;
pub mod raw;
pub mod slices_map;
pub mod smart_map;
pub mod svg;
mod text_import;
pub mod text_styles_map;
pub mod tiff_layers;
pub mod vector_map;
mod xcf;
pub mod xml;

pub use export_estimate::estimate_export_bytes;
use photocraft_codecs::{CodecError, EncodeOptions};
pub use photocraft_codecs::{DdsCompression, DdsOptions, DpxBits};
use photocraft_doc::{Adjustment, ColorMode, Document, Layer, LayerContent};
use photocraft_psd::{PsdError, PsdFile};

pub use adjust_map::ADJUSTMENT_KEYS;
pub use flat::{
    DEFAULT_LOSSY_WEBP_QUALITY, apply_file_encoding, document_to_image, export_png_in_bands, file_encoding, import_gif_frames, import_tiff_page, import_webp_frames,
    tga_alpha_channel_to_transparency, tga_default_bits,
};
pub use psd_export::{PsdExportOptions, document_to_psd, document_to_psd_with};

/// Whether a PSD or PSB of `doc` loses its layers: Photoshop has none in Indexed Color, Bitmap and
/// Multichannel, so such a file is written flattened (or, Multichannel, without them).
pub fn psd_drops_layers(doc: &Document) -> bool {
    match doc.mode {
        ColorMode::Indexed | ColorMode::Bitmap => !palette_map::flattens_losslessly(doc),
        ColorMode::Multichannel => !doc.layers.is_empty(),
        _ => false,
    }
}

pub use psd_import::{psd_to_document, psd_to_document_with};

/// A decoded flat image (raw pixels a host hands over, for one) as a single-layer document, as
/// [`import`] makes one from a PNG: a locked "Background" when opaque, "Layer 0" otherwise.
pub fn import_image(name: &str, image: &photocraft_codecs::Image) -> Result<ImportResult, IoError> {
    flat::image_to_document(name, image)
}

/// Errors from import/export.
#[derive(Debug, thiserror::Error)]
pub enum IoError {
    /// Nothing in it: a download or a sync that never filled the file in, or a save cut short.
    #[error("the file is empty (0 bytes)")]
    Empty,
    /// Paint.NET document decode failure.
    #[error("PDN: {0}")]
    Pdn(String),
    /// Krita document read failure.
    #[error("Krita: {0}")]
    Kra(String),
    /// OpenRaster read failure.
    #[error("OpenRaster: {0}")]
    Ora(String),
    /// A GIMP XCF file that could not be read.
    #[error("XCF: {0}")]
    Xcf(String),
    /// PSD parse/write failure.
    #[error("PSD: {0}")]
    Psd(#[from] PsdError),
    /// Codec failure.
    #[error("codec: {0}")]
    Codec(#[from] CodecError),
    /// The file type could not be determined.
    #[error("unknown file format: {0}")]
    UnknownFormat(String),
    /// The requested conversion is not possible.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// Native `.pcraft` bundle failure.
    #[error("pcraft: {0}")]
    Pcraft(#[from] photocraft_format::FormatError),
    /// Camera raw decode failure.
    #[error("{0}")]
    Raw(#[from] photocraft_raw::RawError),
    /// An SVG that does not parse (or is too large to rasterise).
    #[error("SVG: {0}")]
    Svg(String),
    /// The file could not be read.
    #[error("{0}")]
    Read(String),
    /// A background import or save was cancelled ([`import_with`], [`export_with`]).
    #[error("cancelled")]
    Cancelled,
}

/// Result of [`import`].
#[derive(Debug, Clone)]
pub struct ImportResult {
    /// The imported document.
    pub document: Document,
    /// Human-readable notes about anything approximated or dropped.
    pub warnings: Vec<String>,
    /// Save must not write back to an import-only source, such as Affinity or Paint.NET.
    pub source_read_only: bool,
    /// Only a stand-in picture of the file (an Affinity document whose native data couldn't be
    /// read): Open shows it with its warning; Place and other auxiliary imports refuse it.
    pub preview_only: bool,
}

/// The import note for a file whose horizontal and vertical resolutions (`x`, `y`, in pixels per
/// inch) differ: a document has one resolution, so it keeps the horizontal one and saves it on
/// both axes (#1018). Differences under 0.01 ppi are below what the warning can show.
pub(crate) fn unequal_resolution_warning(x: f64, y: f64) -> Option<String> {
    ((x - y).abs() >= 0.01)
        .then(|| format!("the vertical resolution ({y:.2} ppi) differs from the horizontal ({x:.2} ppi); the document keeps {x:.2} ppi for both"))
}

/// Warnings about a loaded document's layers that render without their stored effect, for
/// sources that carry no import warnings of their own (a crafted `.pcraft`): a Color Lookup
/// whose table can't be applied silently renders as the identity instead (#1763).
pub fn open_warnings(doc: &Document) -> Vec<String> {
    let mut out = Vec::new();
    // Iterative, so no document's nesting can make this recurse.
    let mut stack: Vec<&Layer> = doc.layers.iter().rev().collect();
    while let Some(l) = stack.pop() {
        if let LayerContent::Adjustment(Adjustment::ColorLookup { name: _, size, lut, .. }) = &l.content {
            match lut.as_deref().zip(photocraft_doc::adjust::lut3d_len(*size)) {
                Some((table, len)) if table.len() >= len => {}
                Some((table, len)) => out.push(format!(
                    "layer \"{}\": its Color Lookup table has {} values, but a {size}³ lookup needs {len}; the layer renders without the lookup",
                    l.name,
                    table.len()
                )),
                None => {
                    out.push(format!("layer \"{}\": its Color Lookup has no usable table for a {size}³ lookup; the layer renders without the lookup", l.name))
                }
            }
        }
        if let Some(children) = l.children() {
            stack.extend(children.iter().rev());
        }
    }
    out
}

/// Result of [`export`].
#[derive(Debug, Clone)]
pub struct ExportResult {
    /// Encoded file.
    pub bytes: Vec<u8>,
    /// Human-readable notes about anything approximated or dropped.
    pub warnings: Vec<String>,
}

/// What [`encode_with`] produced: the file's bytes, or for PSD/PSB the file model, which
/// [`Encoded::write_to`] serializes straight into the file, so a save never holds the whole
/// encoded file next to the model (#6607). Either way the bytes are exactly [`export`]'s.
#[derive(Debug, Clone)]
pub enum Encoded {
    /// The encoded file.
    Bytes(Vec<u8>),
    /// A PSD/PSB file, serialized when written.
    Psd(Box<PsdFile>),
}

impl Encoded {
    /// The file's bytes, serializing a PSD/PSB model in memory.
    pub fn into_bytes(self) -> Result<Vec<u8>, IoError> {
        match self {
            Encoded::Bytes(b) => Ok(b),
            Encoded::Psd(file) => Ok(file.to_bytes()?),
        }
    }

    /// [`Self::into_bytes`] without giving up the model.
    pub fn bytes(&self) -> Result<std::borrow::Cow<'_, [u8]>, IoError> {
        match self {
            Encoded::Bytes(b) => Ok(std::borrow::Cow::Borrowed(b)),
            Encoded::Psd(file) => Ok(std::borrow::Cow::Owned(file.to_bytes()?)),
        }
    }

    /// The exact length [`Self::write_to`] writes. Fails, as the write would, for a PSD/PSB
    /// model its writer refuses.
    pub fn encoded_len(&self) -> Result<u64, IoError> {
        match self {
            Encoded::Bytes(b) => Ok(b.len() as u64),
            Encoded::Psd(file) => Ok(file.encoded_len()?),
        }
    }

    /// Writes the file into `w` from its current position (PSD/PSB seeks back to patch lengths).
    /// A PSD/PSB serializer error comes back as `InvalidData`.
    pub fn write_to<W: std::io::Write + std::io::Seek + ?Sized>(&self, w: &mut W) -> std::io::Result<()> {
        match self {
            Encoded::Bytes(b) => w.write_all(b),
            Encoded::Psd(file) => file.write_to(w),
        }
    }
}

/// Result of [`encode_with`].
#[derive(Debug, Clone)]
pub struct EncodedExport {
    /// The file, ready to write.
    pub encoded: Encoded,
    /// Human-readable notes about anything approximated or dropped.
    pub warnings: Vec<String>,
}

impl From<ExportResult> for EncodedExport {
    fn from(r: ExportResult) -> Self {
        EncodedExport { encoded: Encoded::Bytes(r.bytes), warnings: r.warnings }
    }
}

/// Which part of the document's XMP packet and free-form text a flat export embeds.
/// PSD/PSB always keep XMP; `.pcraft` keeps both. Save As and conversions keep the whole packet, as
/// Photoshop's Save As does; Export As starts at `None`, because the packet lists the text of
/// every type layer and one id per placed document (#647).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum XmpEmbed {
    /// Embed the document's whole XMP packet and free-form text.
    #[default]
    All,
    /// Embed no XMP or free-form text.
    None,
}

/// Export options.
#[derive(Debug, Clone)]
pub struct ExportOptions {
    /// Codec options for flat formats.
    pub encode: EncodeOptions,
    /// Write PSB even for `.psd` names when the document is small.
    pub force_psb: bool,
    /// TIFF: keep the layers (Photoshop layer data in tag 37724). Off by default, so scripted
    /// and agent saves (CLI, batch, MCP) write a flat TIFF unless they ask for layers; the app's
    /// Save As sets it from its Layers option, which keeps them as Photoshop does. `false` is
    /// Photoshop's "Discard Layers and Save a Copy".
    pub tiff_layers: bool,
    /// Which part of the document's XMP packet and free-form text a flat export embeds.
    /// PSD/PSB always keep XMP; `.pcraft` keeps both. Everything by default, as Save As does;
    /// Export As offers None.
    pub xmp: XmpEmbed,
    /// PSD/PSB: write the merged image of 8-bit RGB documents with psd-compiler (see [`psdc`]).
    /// On by default; `false` keeps `photocraft_compose`'s composite.
    pub psdc_composite: bool,
    /// PSD/PSB with [`Self::psdc_composite`]: documents both renderers draw alike (plain pixel and
    /// type layers, no effects; `psdc::compose_agrees`) take photocraft-compose's composite, which
    /// renders in bands on every core, instead of psd-compiler's. On by default; `false` always
    /// renders with psd-compiler.
    pub psdc_plain_compose: bool,
    /// Targa: bits per pixel of an RGB file. `None` writes 32 when the document has an alpha
    /// channel or transparency, else 24; Save As asks, starting at [`tga_default_bits`].
    pub tga_bits: Option<TgaBits>,
    /// PSD/PSB: embed the thumbnail image resource (1036), Preferences › File Handling › Image
    /// Previews. On by default, as Photoshop's Always Save.
    pub image_previews: bool,
    /// PSD/PSB: write the real merged image, Preferences › File Handling › Maximize PSD and PSB
    /// File Compatibility (see [`PsdExportOptions::maximize_compatibility`]). On by default, as
    /// Photoshop's Always.
    pub psd_maximize_compatibility: bool,
    /// The path of the document's own file, which linked smart objects that PSD/PSB and layered
    /// TIFF embed are resolved against ([`doc_path::resolve`]).
    pub document_path: Option<std::path::PathBuf>,
    /// Reuse one cache per open document for native saves; other formats ignore it.
    pub pcraft_cache: Option<PcraftExportCache>,
    /// PSD/PSB: one cache per open document for incremental saves (only layers changed since the
    /// last save through it are encoded again; the bytes are a full save's). Other formats
    /// ignore it.
    pub psd_cache: Option<PsdExportCache>,
    /// PSD/PSB and layered TIFF: read and embed the files linked smart objects name (see
    /// [`PsdExportOptions::read_linked_files`]). On by default; automation turns it off.
    pub read_linked_files: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions {
            encode: EncodeOptions::default(),
            force_psb: false,
            tiff_layers: false,
            xmp: XmpEmbed::All,
            tga_bits: None,
            image_previews: true,
            psdc_composite: true,
            psdc_plain_compose: true,
            psd_maximize_compatibility: true,
            document_path: None,
            pcraft_cache: None,
            psd_cache: None,
            read_linked_files: true,
        }
    }
}

/// Bits per pixel of an RGB Targa (Photoshop's Targa Options › Resolution).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TgaBits {
    /// The colours alone, no alpha.
    Bits24,
    /// The colours and an 8-bit alpha: the document's alpha channel, or its transparency.
    Bits32,
}

impl TgaBits {
    /// `24` or `32` as [`TgaBits`]; any other number is `None`.
    pub fn from_bits(bits: u64) -> Option<Self> {
        match bits {
            24 => Some(TgaBits::Bits24),
            32 => Some(TgaBits::Bits32),
            _ => None,
        }
    }

    /// The bits per pixel.
    pub fn bits(self) -> u8 {
        match self {
            TgaBits::Bits24 => 24,
            TgaBits::Bits32 => 32,
        }
    }
}

/// Photoshop document extensions File › Open routes to the PSD reader.
const PSD_EXTS: &[&str] = &["psd", "psb", "psdt"];

/// `true` if `bytes` start with the PSD/PSB signature.
pub fn is_psd(bytes: &[u8]) -> bool {
    bytes.starts_with(b"8BPS")
}

/// PSD/PSB/PSDT by magic, or by a declared Photoshop extension when no other raster
/// signature is present. A PNG/JPEG/TIFF downloaded as `.psd` still opens from its bytes
/// (#5258 review).
fn is_psd_input(name: &str, bytes: &[u8]) -> bool {
    is_psd(bytes) || (PSD_EXTS.iter().any(|e| has_extension(name, e)) && photocraft_codecs::detect(bytes).is_none())
}

/// Imports a file. PSD/PSB, Affinity containers and camera raws are detected by magic; everything
/// else is decoded with `photocraft-codecs`.
pub fn import(name: &str, bytes: &[u8]) -> Result<ImportResult, IoError> {
    import_with_svg_group_depth(name, bytes, photocraft_doc::MAX_GROUP_DEPTH)
}

/// Imports a deep OpenEXR file (`deepscanline`/`deeptile`) **with its depth data**: the
/// document holds one [`photocraft_doc::LayerContent::Deep`] layer that depth-composites
/// (samples sorted by Z, front-to-back) wherever it is rendered. `import` opens the same
/// files flattened; this is the entry point for keeping deep data around (stacking deep
/// layers, editing with depth).
pub fn import_deep_exr(name: &str, bytes: &[u8], limits: &photocraft_codecs::Limits) -> Result<ImportResult, IoError> {
    let img = photocraft_codecs::decode_deep_exr(bytes, limits)?;
    let stem = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = stem.strip_suffix(".exr").unwrap_or(stem);
    let mut doc = Document::new(stem, photocraft_doc::Size::new(img.width, img.height), ColorMode::Rgb, photocraft_color::SampleType::F32);
    doc.layers.clear();
    doc.layers.push(Layer::new(
        stem,
        photocraft_doc::LayerContent::Deep(photocraft_doc::DeepData {
            x: 0,
            y: 0,
            width: img.width,
            height: img.height,
            channels: img.channels.into_iter().map(|c| photocraft_doc::DeepChannel { name: c.name, samples: c.samples }).collect(),
            counts: img.counts,
        }),
    ));
    Ok(ImportResult { document: doc, warnings: Vec::new(), source_read_only: false, preview_only: false })
}

/// [`import`] for a background open: checks `ctl` between stages (and per layer for PSD/PSB) and
/// reports progress. A cancelled import fails with [`IoError::Cancelled`].
pub fn import_with(name: &str, bytes: &[u8], ctl: &photocraft_raster::Interrupt) -> Result<ImportResult, IoError> {
    import_with_svg_group_depth_and_interrupt(name, bytes, photocraft_doc::MAX_GROUP_DEPTH, ctl)
}

/// Imports a file with a configurable SVG editability threshold. SVG groups deeper than this are
/// rasterised during conversion; the XML parser safety cap and document nesting limit stay fixed.
pub fn import_with_svg_group_depth(name: &str, bytes: &[u8], max_group_depth: usize) -> Result<ImportResult, IoError> {
    import_with_svg_group_depth_and_interrupt(name, bytes, max_group_depth, &photocraft_raster::Interrupt::NONE)
}

/// [`import_with`] with the SVG editable-group threshold selected by the user.
pub fn import_with_svg_group_depth_and_interrupt(
    name: &str,
    bytes: &[u8],
    max_group_depth: usize,
    ctl: &photocraft_raster::Interrupt,
) -> Result<ImportResult, IoError> {
    import_with_options_and_interrupt(name, bytes, &ImportOptions { max_group_depth, ..Default::default() }, ctl)
}

/// The user's settings that shape an import.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImportOptions {
    /// SVG groups nested deeper than this are rasterised.
    pub max_group_depth: usize,
    /// The demosaic method camera raws are developed with.
    pub demosaic: raw::Demosaic,
}

impl Default for ImportOptions {
    fn default() -> Self {
        ImportOptions { max_group_depth: photocraft_doc::MAX_GROUP_DEPTH, demosaic: raw::Demosaic::default() }
    }
}

/// [`import`] with the user's import settings.
pub fn import_with_options(name: &str, bytes: &[u8], opts: &ImportOptions) -> Result<ImportResult, IoError> {
    import_with_options_and_interrupt(name, bytes, opts, &photocraft_raster::Interrupt::NONE)
}

/// [`import_with`] with the user's import settings.
pub fn import_with_options_and_interrupt(name: &str, bytes: &[u8], opts: &ImportOptions, ctl: &photocraft_raster::Interrupt) -> Result<ImportResult, IoError> {
    import_for_open_with(name, bytes, opts, ctl).map(|(result, _)| result)
}

/// The ordinary import result plus whether PSD/PSB decoding encountered damaged data.
/// Interactive callers can ask whether to continue before adding the document. This is
/// information, not a save policy: accepting it opens an ordinary, writable document.
/// Non-interactive callers keep using [`import`], which still returns readable content
/// and warnings without requiring confirmation.
///
/// The flag is independent of the wording of `warnings`. An ordinary compatibility
/// warning does not set it. No file is decoded a second time to obtain this information.
pub fn import_for_open(name: &str, bytes: &[u8], opts: &ImportOptions) -> Result<(ImportResult, bool), IoError> {
    import_for_open_with(name, bytes, opts, &photocraft_raster::Interrupt::NONE)
}

/// [`import_for_open`] with cancellation and progress, shared with [`import_with_options_and_interrupt`].
pub fn import_for_open_with(name: &str, bytes: &[u8], opts: &ImportOptions, ctl: &photocraft_raster::Interrupt) -> Result<(ImportResult, bool), IoError> {
    ctl.check().map_err(|_| IoError::Cancelled)?;
    let mut damaged = false;
    let result = import_stages(name, bytes, ctl, opts, &mut damaged)?;
    ctl.check().map_err(|_| IoError::Cancelled)?;
    ctl.progress(1.0);
    Ok((result, damaged))
}

/// [`import_for_open_with`] for bytes the caller shares (a file picked or dropped in the browser):
/// a PSD/PSB is decoded from them in place, as from a file ([`import_source_for_open_with`]): its
/// layers' channel data isn't copied out of the file first, nor the merged image unless it is
/// read, which halves the memory an open holds and saves those copies' time.
pub fn import_shared_for_open_with(
    name: &str,
    bytes: &std::sync::Arc<Vec<u8>>,
    opts: &ImportOptions,
    ctl: &photocraft_raster::Interrupt,
) -> Result<(ImportResult, bool), IoError> {
    if !has_extension(name, photocraft_format::EXTENSION) && !photocraft_format::is_pcraft(bytes) && is_psd(bytes) {
        return import_source_for_open_with(name, photocraft_psd::Source::new(bytes.clone()), ctl);
    }
    import_for_open_with(name, bytes, opts, ctl)
}

/// The PSD/PSB part of an import, from a parse that takes [`PsdFile::from_bytes_and_merged_recovering`]'s
/// `want` and `recover`: of the file's bytes, or of the file itself ([`import_file_for_open_with`]).
/// The layers' pixels are decoded side by side ([`PsdOpen::decode_all`]).
fn import_psd(
    name: &str,
    ctl: &photocraft_raster::Interrupt,
    damaged: &mut bool,
    parse: impl FnOnce(&dyn Fn(&PsdFile) -> bool, &dyn Fn(&PsdFile) -> bool) -> photocraft_psd::Result<(PsdFile, Option<photocraft_psd::Result<Vec<u8>>>)>,
) -> Result<ImportResult, IoError> {
    let mut open = PsdOpen::parse(name, parse)?;
    ctl.check().map_err(|_| IoError::Cancelled)?;
    ctl.progress(0.05);
    open.decode_all(ctl)?;
    let (r, psd_damaged) = open.finish(ctl)?;
    *damaged = psd_damaged;
    Ok(r)
}

/// A PSD/PSB being opened in steps: parsed ([`Self::shared`]), its layers' pixels decoded
/// ([`Self::decode_all`] side by side, or [`Self::step`] a little at a time between frames in the
/// single-threaded browser build), then turned into the document ([`Self::finish`]). The
/// document is the one [`import_shared_for_open_with`] returns, however the pixels were decoded.
pub struct PsdOpen {
    name: String,
    file: PsdFile,
    merged: Option<photocraft_psd::Result<Vec<u8>>>,
    /// The records with pixels and those decoded so far; `None` for a file opened flattened.
    stepper: Option<psd_import::decode::Stepper>,
}

impl std::fmt::Debug for PsdOpen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PsdOpen").field("name", &self.name).field("progress", &self.progress()).finish()
    }
}

impl PsdOpen {
    /// Parses the PSD/PSB in the shared `bytes` (decoded in place, as by
    /// [`import_shared_for_open_with`]); `None` when they aren't one (or are a .pcraft).
    pub fn shared(name: &str, bytes: &std::sync::Arc<Vec<u8>>) -> Option<Result<Self, IoError>> {
        if has_extension(name, photocraft_format::EXTENSION) || photocraft_format::is_pcraft(bytes) || !is_psd(bytes) {
            return None;
        }
        let source = photocraft_psd::Source::new(bytes.clone());
        Some(Self::parse(name, |want, recover| PsdFile::from_source_and_merged_recovering(source, want, recover)))
    }

    fn parse(
        name: &str,
        parse: impl FnOnce(&dyn Fn(&PsdFile) -> bool, &dyn Fn(&PsdFile) -> bool) -> photocraft_psd::Result<(PsdFile, Option<photocraft_psd::Result<Vec<u8>>>)>,
    ) -> Result<Self, IoError> {
        // A merged image the import reads is decoded with the parse: a ZIP one is inflated once.
        // A failed read of the file (one parsed from its source) is a read error, as reading the
        // whole file first would report it.
        let (file, merged) =
            parse(&|f| psd_import::check_group_depth(f).is_ok() && psd_import::merged_needed(f), &psd_import::can_recover_layers).map_err(|e| match e {
                photocraft_psd::PsdError::Read(msg) => IoError::Read(msg),
                e => e.into(),
            })?;
        // Nesting past the document model's cap could never be saved; reject the file with the
        // actionable limit.
        psd_import::check_group_depth(&file)?;
        let stepper = psd_import::layered_pixel_format(&file).map(|fmt| {
            let tree = file.layer_tree_max_depth(photocraft_doc::MAX_GROUP_DEPTH);
            let indices = psd_import::decode::records_with_pixels(&file, &tree);
            psd_import::decode::Stepper::new(&file, psd_import::decode::Layout::of(&file, fmt), indices)
        });
        Ok(PsdOpen { name: name.to_string(), file, merged, stepper })
    }

    /// How far the layers' pixels are decoded (`0.0..=1.0`).
    pub fn progress(&self) -> f32 {
        match &self.stepper {
            Some(s) => {
                let (done, of) = s.progress();
                if of == 0 { 1.0 } else { done as f32 / of as f32 }
            }
            None => 1.0,
        }
    }

    /// Whether every layer's pixels are decoded.
    pub fn decoded(&self) -> bool {
        self.stepper.as_ref().is_none_or(psd_import::decode::Stepper::done)
    }

    /// Decodes bands of the layers' pixels until `more` says to stop (asked after each band of
    /// about a megabyte, so a step decodes at least one) or all are; true once all are.
    pub fn step(&mut self, more: &dyn Fn() -> bool) -> bool {
        match &mut self.stepper {
            Some(s) => s.step(&self.file, more),
            None => true,
        }
    }

    /// Decodes the pixels of every layer not decoded yet, side by side (on the rayon pool; in
    /// order in the single-threaded browser build), reporting progress (5–85 %) to `ctl`.
    pub fn decode_all(&mut self, ctl: &photocraft_raster::Interrupt) -> Result<(), IoError> {
        let Some(s) = &mut self.stepper else { return Ok(()) };
        let (from, of) = s.progress();
        let rest: Vec<usize> = s.pending().to_vec();
        let done = std::sync::atomic::AtomicUsize::new(from);
        let report = || {
            let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            ctl.progress(0.05 + 0.8 * n as f32 / of.max(1) as f32);
        };
        let lay = s.layout();
        let decoded = psd_import::decode::decode_records(&self.file, lay, &rest, &|| ctl.cancelled(), &report);
        s.put(&rest, decoded);
        ctl.check().map_err(|_| IoError::Cancelled)
    }

    /// The document, from the layers' pixels decoded so far (any still missing are decoded now,
    /// in order), its import warnings and whether damaged data was read (see [`import_for_open`]):
    /// [`Self::build`], then [`PsdBuilt::finish`].
    pub fn finish(self, ctl: &photocraft_raster::Interrupt) -> Result<(ImportResult, bool), IoError> {
        self.build(ctl).map(PsdBuilt::finish)
    }

    /// The layers built from their pixels (any still missing are decoded now, in order): all of
    /// the document but its type's last preparation ([`PsdBuilt::finish`]), which a step-at-a-time
    /// open does in a step of its own.
    pub fn build(self, ctl: &photocraft_raster::Interrupt) -> Result<PsdBuilt, IoError> {
        let PsdOpen { name, file, merged, stepper } = self;
        // Read before the conversion, which moves the global blocks into the document.
        let txt2 = file.global_blocks.iter().find(|b| &b.key == b"Txt2").and_then(|b| photocraft_text::psd::parse_txt2(&b.data));
        let pre = stepper.map(psd_import::decode::Stepper::into_decoded).unwrap_or_default();
        let (mut document, warnings, damaged, read_error) = psd_import::psd_to_document_predecoded(file, ctl, merged, pre).ok_or(IoError::Cancelled)?;
        // The file became unreadable while its layers were read from it (`import_file_for_open_with`):
        // the open fails, rather than opening with those layers empty.
        if let Some(e) = read_error {
            return Err(IoError::Read(e.to_string()));
        }
        document.name = name;
        let pending = text_import::type_layers(&document);
        Ok(PsdBuilt { result: ImportResult { document, warnings, source_read_only: false, preview_only: false }, damaged, txt2, pending })
    }
}

/// A PSD/PSB's document with its layers built ([`PsdOpen::build`]), its type not yet prepared.
pub struct PsdBuilt {
    result: ImportResult,
    damaged: bool,
    txt2: Option<photocraft_text::engine_data::Value>,
    /// Type layers still to prepare, last first.
    pending: Vec<photocraft_doc::LayerId>,
}

impl std::fmt::Debug for PsdBuilt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PsdBuilt").field("name", &self.result.document.name).finish()
    }
}

impl PsdBuilt {
    /// The document ready to open: its type prepared (`text_import::prepare`); its warnings and
    /// whether damaged data was read.
    pub fn finish(mut self) -> (ImportResult, bool) {
        self.prepare(&|| true);
        (self.result, self.damaged)
    }

    /// Prepares type layers until `more` says to stop (asked after each, so a call prepares at
    /// least one) or all are; true once all are.
    pub fn prepare(&mut self, more: &dyn Fn() -> bool) -> bool {
        text_import::prepare_some(&mut self.result.document, self.txt2.as_ref(), &mut self.pending, more);
        self.pending.is_empty()
    }
}

/// [`import_for_open_with`] for the file at `path`. A PSD/PSB is parsed from the open file
/// ([`PsdFile::from_source`]) rather than read whole: its channel data is read layer by layer as
/// it is decoded, so opening it needs memory for the document, not for the document plus the
/// file. A read that fails meanwhile (the file is truncated or rewritten, its drive goes away)
/// fails the open. Other formats are read whole.
#[cfg(any(unix, windows))]
pub fn import_file_for_open_with(
    name: &str,
    path: &std::path::Path,
    opts: &ImportOptions,
    ctl: &photocraft_raster::Interrupt,
) -> Result<(ImportResult, bool), IoError> {
    let read_failed = |e: std::io::Error| IoError::Read(format!("{}: {e}", path.display()));
    ctl.check().map_err(|_| IoError::Cancelled)?;
    let source = photocraft_psd::FileSource::open(path).map_err(read_failed)?;
    let mut magic = [0u8; 4];
    let psd = !has_extension(name, photocraft_format::EXTENSION) && photocraft_psd::ReadAt::read_at(&source, 0, &mut magic).is_ok() && is_psd(&magic);
    if !psd {
        drop(source);
        let bytes = photocraft_format::read_file(path).map_err(read_failed)?;
        return import_for_open_with(name, &bytes, opts, ctl);
    }
    import_source_for_open_with(name, photocraft_psd::Source::new(source), ctl)
}

/// [`import_file_for_open_with`] for a PSD/PSB in any [`photocraft_psd::ReadAt`] source.
pub fn import_source_for_open_with(name: &str, source: photocraft_psd::Source, ctl: &photocraft_raster::Interrupt) -> Result<(ImportResult, bool), IoError> {
    ctl.check().map_err(|_| IoError::Cancelled)?;
    let mut damaged = false;
    let r = import_psd(name, ctl, &mut damaged, |want, recover| PsdFile::from_source_and_merged_recovering(source, want, recover))?;
    ctl.check().map_err(|_| IoError::Cancelled)?;
    ctl.progress(1.0);
    Ok((r, damaged))
}

/// [`import_file_for_open_with`] without the damage flag.
#[cfg(any(unix, windows))]
pub fn import_file(name: &str, path: &std::path::Path, opts: &ImportOptions, ctl: &photocraft_raster::Interrupt) -> Result<ImportResult, IoError> {
    import_file_for_open_with(name, path, opts, ctl).map(|(result, _)| result)
}

/// Dispatches format-specific importers and propagates a structured PSD damage
/// flag alongside the ordinary best-effort import result.
fn import_stages(name: &str, bytes: &[u8], ctl: &photocraft_raster::Interrupt, opts: &ImportOptions, damaged: &mut bool) -> Result<ImportResult, IoError> {
    if bytes.is_empty() {
        return Err(IoError::Empty);
    }
    // A declared native extension must reach its loader so malformed bundles retain format errors.
    if has_extension(name, photocraft_format::EXTENSION) || photocraft_format::is_pcraft(bytes) {
        let document = photocraft_format::load_from_bytes(bytes)?;
        return Ok(ImportResult { warnings: open_warnings(&document), document, source_read_only: false, preview_only: false });
    }
    // Magic first: an Affinity file renamed .psd is still Affinity (#5258 corpus
    // preview_never_saves_back_to_its_native_or_renamed_source).
    if is_psd(bytes) {
        return import_psd(name, ctl, damaged, |want, recover| PsdFile::from_bytes_and_merged_recovering(bytes, want, recover));
    }
    if affinity::is_affinity(bytes) || affinity::has_extension(name) {
        return affinity::import(name, bytes);
    }
    if ora::is_ora(bytes) || has_extension(name, "ora") {
        return ora::import(name, bytes, ctl);
    }
    // Krita files are ZIP containers. A recognized raster signature still wins over a
    // misleading .kra suffix (as with SVG imports).
    if kra::is_kra(bytes) || (kra::EXTENSIONS.iter().any(|e| has_extension(name, e)) && photocraft_codecs::detect(bytes).is_none()) {
        return kra::import(name, bytes, ctl);
    }
    // GIMP files are gzip or raw; as above, a recognized raster signature still wins over a
    // misleading .xcf suffix.
    if xcf::is_xcf(bytes) || (has_extension(name, "xcf") && photocraft_codecs::detect(bytes).is_none()) {
        return xcf::import(name, bytes, ctl);
    }
    if xcf::is_gzipped_xcf(name, bytes) {
        return xcf::import(name, &xcf::gunzip(bytes)?, ctl);
    }
    if has_extension(name, "pdn") || bytes.starts_with(b"PDN3") {
        return pdn::import(name, bytes, ctl);
    }
    if raw::is_raw(bytes) {
        return raw::import_raw_demosaic(name, bytes, opts.demosaic);
    }
    if is_svg_input(name, bytes) {
        return svg::import_svg_with_group_depth(name, bytes, opts.max_group_depth);
    }
    // A `.psd`/`.psb`/`.psdt` with no raster signature keeps the PSD error instead of
    // `codec: unrecognized image format` (#5258). Magic already returned above.
    if is_psd_input(name, bytes) {
        return import_psd(name, ctl, damaged, |want, recover| PsdFile::from_bytes_and_merged_recovering(bytes, want, recover));
    }
    flat::import_flat(name, bytes)
}

/// Extension names can be wrong (for example, an image downloaded as WebP and renamed `.svg`).
/// Valid plain SVG is recognized by its XML content; an otherwise unknown `.svg` is passed to the
/// SVG parser for a useful malformed-file error, and `.svgz` disambiguates gzip streams.
fn is_svg_input(name: &str, bytes: &[u8]) -> bool {
    // Keep the SVG extension as a fallback for malformed files so the SVG parser can return an
    // actionable SVG error. A recognized raster signature still wins over a misleading `.svg`
    // suffix (for example, a WebP downloaded as Firefox_logo.svg).
    svg::is_svg(bytes)
        || (has_extension(name, "svg") && photocraft_codecs::detect(bytes).is_none())
        || (has_extension(name, "svgz") && bytes.starts_with(&[0x1f, 0x8b]))
}

fn extension(name_or_ext: &str) -> String {
    name_or_ext.rsplit(['.', '/', '\\']).next().unwrap_or(name_or_ext).to_ascii_lowercase()
}

fn has_extension(name: &str, expected: &str) -> bool {
    name.rsplit(['/', '\\']).next().and_then(|name| name.rsplit_once('.')).is_some_and(|(base, ext)| !base.is_empty() && ext.eq_ignore_ascii_case(expected))
}

/// The document as it is written to `name` (a file name, path or bare extension): a copy whose
/// name is that file's own, so a `.pcraft` manifest reports the file it lives in — the name the
/// session adopts on the save that wrote it, and the name every other format gives the document
/// when it is opened (#3312). A bare extension ("pcraft") names no file and changes nothing.
pub fn named_for_file<'a>(doc: &'a Document, name: &str) -> std::borrow::Cow<'a, Document> {
    let file = name.contains(['/', '\\', '.']).then(|| name.rsplit(['/', '\\']).next().unwrap_or(name));
    match file {
        Some(file) if !file.is_empty() && doc.name != file => {
            let mut owned = (*doc).clone();
            owned.name = file.to_string();
            std::borrow::Cow::Owned(owned)
        }
        _ => std::borrow::Cow::Borrowed(doc),
    }
}

/// Exports `doc` to the format named by `name_or_ext` (a file name, path or
/// bare extension).
pub fn export(doc: &Document, name_or_ext: &str, opts: &ExportOptions) -> Result<ExportResult, IoError> {
    export_with(doc, name_or_ext, opts, &photocraft_raster::Interrupt::NONE)
}

/// [`export`] for a background save (#3389): reports how far encoding has got through `ctl`
/// (monotonic, `1.0` once the bytes are ready; per layer and per composite band for PSD/PSB and
/// layered TIFF, in coarse steps for the other formats) and checks it between stages. A cancelled
/// export fails with [`IoError::Cancelled`]; otherwise the bytes are exactly [`export`]'s.
pub fn export_with(doc: &Document, name_or_ext: &str, opts: &ExportOptions, ctl: &photocraft_raster::Interrupt) -> Result<ExportResult, IoError> {
    let r = checked_stages(doc, name_or_ext, opts, ctl)?;
    let bytes = r.encoded.into_bytes()?;
    ctl.check().map_err(|_| IoError::Cancelled)?;
    ctl.progress(1.0);
    Ok(ExportResult { bytes, warnings: r.warnings })
}

/// [`export_with`] up to the point where the file can be written: PSD/PSB stop at the file model,
/// which [`Encoded::write_to`] serializes into the file as it goes (#6607); every other format is
/// encoded. Every pixel is read from the document (scratch included, and checked as
/// [`export_with`] checks it) before this returns: the model holds the encoded channels, never a
/// reference to the document's tiles. Reports progress up to `1.0` once the result is ready.
pub fn encode_with(doc: &Document, name_or_ext: &str, opts: &ExportOptions, ctl: &photocraft_raster::Interrupt) -> Result<EncodedExport, IoError> {
    let r = checked_stages(doc, name_or_ext, opts, ctl)?;
    ctl.check().map_err(|_| IoError::Cancelled)?;
    ctl.progress(1.0);
    Ok(r)
}

/// [`export_stages`] refused when the document's scratch was, or became, unreadable while its
/// pixels were read (previews included): their placeholders must never be saved.
fn checked_stages(doc: &Document, name_or_ext: &str, opts: &ExportOptions, ctl: &photocraft_raster::Interrupt) -> Result<EncodedExport, IoError> {
    ctl.check().map_err(|_| IoError::Cancelled)?;
    let r = export_stages(doc, name_or_ext, opts, ctl)?;
    ctl.check().map_err(|_| IoError::Cancelled)?;
    Ok(r)
}

/// Run `f` with an interrupt whose progress `0..=1` fills `lo..=hi` of `ctl`'s (same cancellation).
pub(crate) fn with_span<R>(ctl: &photocraft_raster::Interrupt, lo: f32, hi: f32, f: impl FnOnce(&photocraft_raster::Interrupt) -> R) -> R {
    let cancelled = || ctl.cancelled();
    let progress = |p: f32| ctl.progress(lo + (hi - lo) * p.clamp(0.0, 1.0));
    f(&photocraft_raster::Interrupt::new(&cancelled, &progress))
}

/// Where a .pcraft save's progress stands once its thumbnail, then its 1024 px composite preview,
/// are rendered (the bundle itself is written after them).
const PCRAFT_THUMBNAIL_DONE: f32 = 0.15;
const PCRAFT_PREVIEWS_DONE: f32 = 0.4;
/// The share of a PSD/PSB export spent converting the document (layers, then the composite)
/// before its bytes are assembled: about 2.7 s of 3.0 s for a 24 MP, 5-layer RGB/8 document.
const PSD_MODEL_DONE: f32 = 0.9;

fn export_stages(doc: &Document, name_or_ext: &str, opts: &ExportOptions, ctl: &photocraft_raster::Interrupt) -> Result<EncodedExport, IoError> {
    let ext = extension(name_or_ext);
    if ext == "pdn" {
        return Err(IoError::Unsupported("PDN is import-only; save as .pcraft to preserve all layers and blend modes".into()));
    }
    if affinity::EXTENSIONS.contains(&ext.as_str()) {
        return Err(IoError::Unsupported("Affinity export is not implemented; save a new PSD, PNG or .pcraft copy".into()));
    }
    if kra::EXTENSIONS.contains(&ext.as_str()) {
        return Err(IoError::Unsupported("Krita files are import-only; save as .ora to open the layers in Krita, or .pcraft to keep everything".into()));
    }
    if ext == "xcf" {
        return Err(IoError::Unsupported(
            "XCF is GIMP's own format and Capishot only opens it; save as .pcraft to keep the layers, or export a flat image".into(),
        ));
    }
    if ext == "ora" {
        return ora::export(doc).map(EncodedExport::from);
    }
    if ext == "pdf" {
        return pdf::export(doc).map(EncodedExport::from);
    }
    if ext == photocraft_format::EXTENSION {
        let doc = named_for_file(doc, name_or_ext);
        let thumbnail = Some(photocraft_compose::thumbnail(doc.as_ref(), 256));
        ctl.check().map_err(|_| IoError::Cancelled)?;
        ctl.progress(PCRAFT_THUMBNAIL_DONE);
        let composite = Some(photocraft_compose::thumbnail(doc.as_ref(), 1024));
        ctl.check().map_err(|_| IoError::Cancelled)?;
        ctl.progress(PCRAFT_PREVIEWS_DONE);
        let previews = photocraft_format::SaveOptions { thumbnail, composite };
        let bytes = match &opts.pcraft_cache {
            Some(cache) => cache.encode(doc.as_ref(), &previews)?,
            None => photocraft_format::save_to_bytes(doc.as_ref(), &previews)?,
        };
        return Ok(ExportResult { bytes, warnings: Vec::new() }.into());
    }
    if ext == "psd" || ext == "psb" {
        // Capishot's seal: the merged image comes from psd-compiler (see `psdc`), on the desktop
        // and in the browser alike. The file is then written without the compositor's merged
        // image (it would be rendered only to be replaced) and psd-compiler fills it in.
        // Without Maximize Compatibility the merged image is Photoshop's white placeholder: there
        // is nothing for psd-compiler to render.
        let psdc = opts.psdc_composite && opts.psd_maximize_compatibility && psdc::renders_merged(doc);
        // The preview is rendered first, while only the document is in memory: its full-size
        // render would otherwise come on top of the finished file model (#6607).
        let preview = opts.image_previews.then(|| psd_thumbnail::resource(doc));
        let build = |merged_image: bool| -> Result<(PsdFile, Vec<String>), IoError> {
            let o = PsdExportOptions {
                force_psb: opts.force_psb || ext == "psb",
                maximize_compatibility: opts.psd_maximize_compatibility,
                document_path: opts.document_path.clone(),
                merged_image,
                read_linked_files: opts.read_linked_files,
                cache: opts.psd_cache.clone(),
                ..Default::default()
            };
            let (mut file, mut warnings) = with_span(ctl, 0.0, PSD_MODEL_DONE, |ctl| psd_export::document_to_psd_interruptible(doc, &o, ctl));
            // A cancelled conversion stops early with an incomplete model: never write it.
            ctl.check().map_err(|_| IoError::Cancelled)?;
            if !doc.metadata.text.is_empty() {
                warnings.push("free-form text metadata is not supported by PSD/PSB; it will be dropped".into());
            }
            warnings.extend(tiff_layers::strip_foreign_order_blocks(&mut file));
            if let Some(preview) = &preview {
                match preview {
                    // Beside the other resources Photoshop writes ahead of the version info.
                    Ok(r) => {
                        let at = file.resources.iter().position(|r| r.id == photocraft_psd::resources::ids::VERSION_INFO).unwrap_or(file.resources.len());
                        file.resources.insert(at, r.clone());
                    }
                    Err(e) => warnings.push(format!("image preview not saved: {e}")),
                }
            }
            // Never write a header the reader would refuse (e.g. a zero-sized canvas).
            file.header.validate()?;
            Ok((file, warnings))
        };
        let (mut file, mut warnings) = build(!psdc)?;
        // Without psd-compiler the model is serialized as the file is written (#6607).
        if !psdc {
            return Ok(EncodedExport { encoded: Encoded::Psd(Box::new(file)), warnings });
        }
        // psd-compiler reads the file's bytes, so here they are held.
        let bytes = file.to_bytes()?;
        let failed = match psdc::recomposite(&mut file, &bytes, doc, opts.psdc_plain_compose, opts.psd_cache.as_ref()) {
            Ok(Some(bytes)) => return Ok(ExportResult { bytes, warnings }.into()),
            Ok(None) => None,
            Err(e) => Some(format!("the merged image was not compiled with psd-compiler: {e}")),
        };
        drop((file, bytes));
        // psd-compiler didn't render it: the compositor's merged image after all.
        let (file, w) = build(true)?;
        warnings = w;
        warnings.extend(failed);
        return Ok(EncodedExport { encoded: Encoded::Psd(Box::new(file)), warnings });
    }
    let format = photocraft_codecs::from_extension(&ext).ok_or_else(|| IoError::UnknownFormat(name_or_ext.to_string()))?;
    if format == photocraft_codecs::Format::Tiff && opts.tiff_layers && tiff_layers::would_write_layers(doc) {
        return tiff_layers::export_layered(doc, opts, ctl).map(EncodedExport::from);
    }
    flat::export_flat_with(doc, format, opts, ctl).map(EncodedExport::from)
}

/// The PSD's merged composite as straight RGBA floats (row-major), converted
/// with the document pixel model and un-matted from white (Photoshop mattes
/// the merged image of transparent documents). Used as the compositing oracle.
pub fn merged_composite(file: &PsdFile) -> Result<Vec<[f32; 4]>, IoError> {
    let h = &file.header;
    h.validate()?;
    if h.color_mode == photocraft_psd::ColorMode::Rgb && file.merged_has_alpha() {
        // Preserve native sample precision before removing the white matte.
        let raw = file.decode_merged()?;
        let plane = raw.len() / usize::from(h.channels);
        if plane == 0 {
            return Err(PsdError::Invalid("empty RGB composite".into()).into());
        }
        let planes = raw
            .chunks_exact(plane)
            .take(4)
            .map(|bytes| match h.depth {
                32 => Ok(photocraft_psd::pixels::samples_f32(bytes)),
                16 => Ok(photocraft_psd::pixels::samples_u16(bytes).into_iter().map(|v| f32::from(v) / 65535.0).collect()),
                _ => photocraft_psd::pixels::plane_to_u8(bytes, h.depth, h.width as usize, h.height as usize)
                    .map(|values| values.into_iter().map(|v| f32::from(v) / 255.0).collect()),
            })
            .collect::<Result<Vec<_>, _>>()?;
        let [r, g, b, a] = planes.as_slice() else { return Err(PsdError::Invalid("missing RGB composite channels".into()).into()) };
        return Ok(r
            .iter()
            .zip(g)
            .zip(b)
            .zip(a)
            .map(|(((&r, &g), &b), &a)| {
                let mut pixel = [r, g, b, a];
                let alpha = pixel[3];
                for c in pixel.iter_mut().take(3) {
                    *c = pixels::unmatte(*c, alpha, 1.0);
                    if h.depth != 32 {
                        *c = c.clamp(0.0, 1.0);
                    }
                }
                pixel
            })
            .collect());
    }
    // The RGBA8 preview clips signed/HDR values. Decode float merged images at their
    // original depth through the model path below; they are the rendering oracle.
    let img = if h.depth == 32 { None } else { file.composite_rgba8().ok() };
    // CMYK goes through the colour-managed model conversion (the PSD crate's RGBA preview is a
    // naive, profile-free conversion).
    if let (Some(img), false) = (img, matches!(h.color_mode, photocraft_psd::ColorMode::Lab | photocraft_psd::ColorMode::Cmyk)) {
        let unmatte = file.merged_has_alpha();
        return Ok(img
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                let mut v: [f32; 4] = std::array::from_fn(|i| f32::from(p[i]) / 255.0);
                if unmatte {
                    for c in 0..3 {
                        v[c] = pixels::unmatte(v[c], v[3], 1.0).clamp(0.0, 1.0);
                    }
                }
                v
            })
            .collect());
    }
    // Generic path (Lab, CMYK and others) via the raster model conversion.
    // Keep the merged-alpha marker while discarding layers: otherwise an extra
    // spot/alpha channel in an opaque composite is mistaken for transparency.
    let layer_info = Some(photocraft_psd::LayerInfo { merged_alpha: file.merged_has_alpha(), layers: Vec::new(), padding: None });
    let (doc, _) = psd_to_document(&PsdFile { layer_info, ..file.clone() });
    // Multichannel documents keep their channels apart (no layer): composite them.
    if doc.layers.is_empty() && doc.mode == photocraft_color::ColorMode::Multichannel {
        return Ok(photocraft_compose::flatten(&doc).px);
    }
    let l = doc.layers.first().ok_or_else(|| IoError::Unsupported("no merged image".into()))?;
    let s = l.surface().ok_or_else(|| IoError::Unsupported("no merged image".into()))?;
    // CMYK reads through the file's own profile, as the compositor reads its layers, so a tagged
    // file's merged image and its composite are compared in the same colours.
    let cmyk = photocraft_compose::cmyk_space(&doc);
    Ok(photocraft_color::convert::with_cmyk_space(cmyk.as_ref(), || photocraft_compose::surface_to_buffer(s, doc.bounds()).px))
}

#[cfg(test)]
mod tests {
    use super::{ImportOptions, import, import_for_open, is_psd_input, is_svg_input};
    use photocraft_psd::{Compression, Version, testgen};

    /// Shared bytes decode a PSD in place (as a file is) to the same document, damage flag and
    /// warnings as the bytes copied, for every compression and both versions; a damaged channel
    /// too.
    #[test]
    fn shared_bytes_open_a_psd_as_the_copied_bytes_do() {
        let mut cases = Vec::new();
        for v in [Version::Psd, Version::Psb] {
            for c in [Compression::Raw, Compression::Rle, Compression::Zip, Compression::ZipPrediction] {
                cases.push(testgen::small(v, c).to_bytes().unwrap());
            }
        }
        let mut damaged = testgen::small(Version::Psd, Compression::Rle);
        damaged.layers_mut()[0].channels.iter_mut().find(|c| c.id == 0).unwrap().data.truncate(3);
        cases.push(damaged.to_bytes().unwrap());
        for bytes in cases {
            let (a, da) = import_for_open("x.psd", &bytes, &ImportOptions::default()).unwrap();
            let shared = std::sync::Arc::new(bytes.clone());
            let (b, db) = super::import_shared_for_open_with("x.psd", &shared, &ImportOptions::default(), &photocraft_raster::Interrupt::NONE).unwrap();
            assert_eq!(da, db, "damage");
            assert_eq!(a.warnings, b.warnings);
            let (wa, wb) = (a.document.walk(), b.document.walk());
            assert_eq!(wa.len(), wb.len());
            for ((_, _, la), (_, _, lb)) in wa.iter().zip(&wb) {
                assert_eq!(la.name, lb.name);
                let r = a.document.bounds();
                match (la.surface(), lb.surface()) {
                    (Some(x), Some(y)) => assert_eq!(x.to_interleaved(r), y.to_interleaved(r), "{}", la.name),
                    (None, None) => {}
                    _ => panic!("{}: one has pixels", la.name),
                }
            }
        }
    }

    /// Verifies a valid PSD remains editable after import.
    #[test]
    fn valid_psd_can_still_be_edited() {
        let bytes = testgen::small(Version::Psd, Compression::Raw).to_bytes().unwrap();
        let imported = import("valid.psd", &bytes).unwrap();
        assert!(!imported.source_read_only);
    }

    /// Verifies corrupt PSD channels produce warnings and an interactive damage flag
    /// without rejecting otherwise readable headless imports.
    #[test]
    fn unreadable_psd_channel_keeps_best_effort_import_and_reports_damage() {
        let mut file = testgen::small(Version::Psd, Compression::Raw);
        let channel = file.layers_mut()[0].channels.iter_mut().find(|c| c.id == 0).unwrap();
        channel.data.clear();
        let bytes = file.to_bytes().unwrap();
        let imported = import("damaged.psd", &bytes).unwrap();
        assert!(!imported.source_read_only);
        assert!(imported.warnings.iter().any(|w| w.contains("could not be decoded")));
        let (opened, damaged) = import_for_open("damaged.psd", &bytes, &ImportOptions::default()).unwrap();
        assert!(damaged);
        assert!(!opened.source_read_only);
        assert!(!opened.preview_only);
        assert_eq!(opened.warnings, imported.warnings);
        assert_eq!(opened.document.layers.len(), imported.document.layers.len());
    }

    /// Verifies healthy PSD data never requires damage confirmation.
    #[test]
    fn valid_psd_does_not_request_damage_confirmation() {
        let bytes = testgen::small(Version::Psd, Compression::Raw).to_bytes().unwrap();
        let (result, damaged) = import_for_open("valid.psd", &bytes, &ImportOptions::default()).unwrap();
        assert!(!damaged);
        assert!(!result.source_read_only);
    }

    #[test]
    fn svg_extension_does_not_override_another_format_signature() {
        let webp_header = b"RIFF\x04\0\0\0WEBP";
        assert!(!is_svg_input("Firefox_logo,_2019.svg", webp_header));
        assert!(is_svg_input("drawing.svg", b"<?xml version=\"1.0\"?><svg/>"));
        assert!(is_svg_input("drawing.svgz", &[0x1f, 0x8b, 0, 0]));
        assert!(!is_svg_input("drawing.svgz", webp_header));
    }

    #[test]
    fn photoshop_extension_reaches_the_psd_loader() {
        // A declared .psd/.PSB/.psdt must not fall through to codecs (#5258).
        for name in ["photo.psd", "dir/Photo.PSD", r"C:\w\a.PSB", "card.psdt"] {
            assert!(is_psd_input(name, b"not a signature"), "{name}");
        }
        assert!(!is_psd_input("photo.png", b"not a signature"));
        assert!(is_psd_input("renamed.png", b"8BPS"));
        let err = import("photo.psd", b"not a photoshop file").expect_err("named .psd is a PSD parse, not a codec miss");
        let msg = err.to_string();
        assert!(msg.starts_with("PSD:"), "{msg}");
        assert!(!msg.contains("unrecognized image format"), "{msg}");
        // A renamed Affinity file keeps the Affinity loader (magic before the .psd suffix).
        assert!(!super::is_psd(b"\0\xffKA"));
    }

    /// A common mislabeled download: PNG/JPEG bytes named `.psd` open from the signature,
    /// as on main and in Photoshop.
    #[test]
    fn raster_bytes_named_psd_still_open() {
        use photocraft_codecs::{ChannelLayout, EncodeOptions, Format, Image};
        let n = 8 * 8 * 3;
        let img = Image::from_u8(8, 8, ChannelLayout::Rgb, vec![180; n]).unwrap();
        let png = photocraft_codecs::encode(&img, Format::Png, &EncodeOptions::default()).unwrap();
        let jpeg = photocraft_codecs::encode(&img, Format::Jpeg, &EncodeOptions::default()).unwrap();
        for (name, bytes) in [("download.psd", png.as_slice()), ("scan.PSB", jpeg.as_slice())] {
            assert!(!is_psd_input(name, bytes), "{name}");
            let d = import(name, bytes).unwrap_or_else(|e| panic!("{name}: {e}")).document;
            assert_eq!(d.bounds().width(), 8, "{name}");
            assert_eq!(d.bounds().height(), 8, "{name}");
        }
    }
}
