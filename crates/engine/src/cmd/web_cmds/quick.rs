use super::optimizer::{optimize, web_document, web_exif, web_warnings, web_xmp};
use super::settings::WebSettings;
use super::{EngineError, Result, Session, Value, bad, join, json, other, stem, write_file};

// ---------- Export Preferences / Quick Export ----------

/// File › Export › Export Preferences…: sets the given `export.*` preferences through `prefs.set`
/// (validated like any other preference) and returns the whole section.
pub(super) fn export_preferences(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "file.export.exportPreferences";
    let mut values = serde_json::Map::new();
    for (k, key) in [
        ("quickExportFormat", "export.quickExportFormat"),
        ("quickExportLocation", "export.quickExportLocation"),
        ("jpegQuality", "export.jpegQuality"),
        ("webpLossless", "export.webpLossless"),
        ("webpQuality", "export.webpQuality"),
        ("avifQuality", "export.avifQuality"),
        ("metadata", "export.metadata"),
        ("convertToSrgb", "export.convertToSrgb"),
    ] {
        if let Some(v) = p.get(k) {
            values.insert(key.into(), v.clone());
        }
    }
    if !values.is_empty() {
        s.execute("prefs.set", json!({"values": values})).map_err(|e| bad(cmd, e.to_string()))?;
    }
    Ok(json!({"section": "export", "values": s.prefs().get("export").unwrap_or(Value::Null)}))
}

/// The Quick Export format's extension (Export Preferences › Format).
fn quick_export_ext(s: &Session) -> String {
    serde_json::to_value(s.prefs().export.quick_export_format).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_else(|| "png".into())
}

/// Where Quick Export writes the active document with no `path` given: `<name>.<format>` beside
/// its file, when Export Preferences › Location is Same Folder and the document has a file.
pub fn quick_export_target(s: &Session) -> Option<String> {
    let same = s.prefs().export.quick_export_location == crate::prefs::ExportLocation::SameFolder;
    let dp = s.active()?.path.as_deref().filter(|_| same)?;
    let dir = std::path::Path::new(dp).parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    Some(join(&dir, &format!("{}.{}", stem(dp), quick_export_ext(s))))
}

/// Whether [`quick_export_target`] is the active document's own file (a document opened from
/// `photo.png` and exported as PNG), which Quick Export must not replace without asking (#6599).
pub fn quick_export_target_is_own_file(s: &Session) -> bool {
    let own = s.active().and_then(|d| d.path.as_deref());
    quick_export_target(s).zip(own).is_some_and(|(target, own)| crate::file_cmds::same_file(&target, own))
}

/// A Quick Export with everything decided: only the encoding is left, which can run on any thread.
pub struct QuickExport {
    doc: std::sync::Arc<photocraft_doc::Document>,
    prefs: crate::prefs::Export,
    path: String,
    format: String,
}

/// What Quick Export writes for the active document: the format, quality, metadata, colour space
/// and location from Export Preferences. `path` overrides the location ("ask" needs one).
pub fn quick_export_of(s: &Session, p: &Value) -> Result<QuickExport> {
    let cmd = "file.export.quickExport";
    let path = match p.get("path").and_then(Value::as_str).filter(|v| !v.is_empty()) {
        Some(v) => v.to_string(),
        None => {
            let Some(target) = quick_export_target(s) else {
                return Err(bad(cmd, "missing `path` (Export Preferences › Location is \"ask\", or the document was never saved)"));
            };
            // The document's own file is never replaced by an export the user didn't name (#6599).
            if quick_export_target_is_own_file(s) {
                return Err(bad(cmd, format!("the export would replace the document's own file {target}; give a `path`")));
            }
            target
        }
    };
    // The name typed in the save dialog wins over Export Preferences' format: Quick Export as PNG
    // renamed to `photo.jpeg` must write a JPEG, not PNG bytes upload checks refuse (#8519).
    let format = match crate::file_cmds::extension(&path).as_deref() {
        None => quick_export_ext(s),
        Some("jpg" | "jpeg") => "jpg".into(),
        Some(e @ ("png" | "gif" | "webp" | "avif" | "exr")) => e.into(),
        Some(e) => return Err(bad(cmd, format!("Quick Export writes PNG, JPEG, GIF, WebP, AVIF or EXR, not .{e}; use Export As"))),
    };
    let doc = s.active().ok_or(EngineError::NoDocument)?.doc.clone();
    Ok(QuickExport { doc, prefs: s.prefs().export.clone(), path, format })
}

impl QuickExport {
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The file's bytes, and what the format couldn't keep.
    pub fn encode(&self) -> Result<(Vec<u8>, Vec<String>)> {
        let (doc, prefs) = (&*self.doc, &self.prefs);
        if self.format == "exr" {
            // EXR keeps floating-point scene values. The ordinary exporter converts to linear
            // light; the web/sRGB pipeline would instead clamp HDR and negative values.
            let opts = photocraft_io::ExportOptions { xmp: photocraft_io::XmpEmbed::None, ..Default::default() };
            let out = photocraft_io::export(doc, "exr", &opts).map_err(other)?;
            return Ok((out.bytes, out.warnings));
        }
        if matches!(self.format.as_str(), "webp" | "avif") {
            // WebP uses the regular exporter. Its optional quality is in the Photoshop-style
            // 0–12 save scale: invert that mapping so the codec receives the chosen 1–100.
            // Keeping quality absent preserves the historical lossless Quick Export behavior.
            // (AVIF is written without an ICC profile: the exporter converts to sRGB in any case.)
            let (wdoc, _, _) = web_document(doc, &json!({}), &WebSettings { convert_to_srgb: prefs.convert_to_srgb, ..Default::default() })?;
            let webp = (self.format == "webp" && !prefs.webp_lossless).then(|| (f64::from(prefs.webp_quality.clamp(1, 100)) - 1.0) * 12.0 / 99.0);
            let avif = (self.format == "avif").then(|| prefs.avif_quality.clamp(1, 100) as u8);
            return crate::file_cmds::encode(&wdoc, &self.path, crate::file_cmds::SaveOpts { quality: webp, avif_quality: avif, ..Default::default() });
        }
        let metadata = match serde_json::to_value(prefs.metadata).ok().as_ref().and_then(Value::as_str) {
            Some("all") => "all",
            Some("none") => "none",
            _ => "copyright",
        };
        let mut o = json!({"metadata": metadata, "convertToSrgb": prefs.convert_to_srgb, "transparency": true, "matte": "#ffffff", "format": "png24"});
        match self.format.as_str() {
            "jpg" => {
                o["format"] = json!("jpeg");
                o["quality"] = json!(prefs.jpeg_quality.min(100));
            }
            "gif" => o["format"] = json!("gif"),
            _ => {}
        }
        let st = WebSettings::from_params(&o, "file.export.quickExport")?;
        let (wdoc, _, _) = web_document(doc, &json!({}), &st)?;
        let buf = photocraft_compose::flatten(&wdoc);
        let xmp = web_xmp(doc, st.metadata);
        let exif = web_exif(doc, st.metadata);
        let opt = optimize(
            &buf.px,
            wdoc.size.width as usize,
            wdoc.bounds(),
            &st,
            wdoc.icc_profile.as_deref().map(|v| v.as_slice()),
            exif,
            xmp.as_deref(),
            wdoc.resolution_dpi,
            false,
        )?;
        Ok((opt.bytes, web_warnings(&st, exif, wdoc.resolution_dpi)))
    }
}

/// File › Export › Quick Export as <format> ([`quick_export_of`]).
pub(super) fn quick_export(s: &mut Session, p: &Value) -> Result<Value> {
    let export = quick_export_of(s, p)?;
    let (bytes, warnings) = export.encode()?;
    write_file(&export.path, &bytes)?;
    crate::automate_cmds::fire_event(s, "export");
    Ok(json!({"path": export.path, "format": export.format, "bytes": bytes.len(), "warnings": warnings}))
}
