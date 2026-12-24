//! Files on the user's disk: where the browser has the File System Access API (Chrome, Edge and
//! Opera on a computer), a file picked in File › Open, dropped on the page or named in Save As is
//! kept by its handle under a key (a path like `mjk3f2a-3:/01.psd`), so File › Save of that document writes
//! the same file in place instead of downloading another copy. Elsewhere, and when a write fails,
//! saves download as before. See `save_handles.js`.

use std::cell::Cell;

use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/src/save_handles.js")]
extern "C" {
    fn sh_supported() -> bool;
    fn sh_can_open() -> bool;
    #[wasm_bindgen(catch)]
    async fn sh_open(multiple: bool, description: &str, exts: js_sys::Array) -> Result<JsValue, JsValue>;
    fn sh_watch_drops();
    fn sh_claim(name: &str, size: f64) -> String;
    #[wasm_bindgen(catch)]
    async fn sh_pick(suggested: &str, description: &str, mime: &str, ext: &str) -> Result<JsValue, JsValue>;
    fn sh_has(key: &str) -> bool;
    fn sh_forget(key: &str);
    fn sh_prepare(key: &str);
    #[wasm_bindgen(catch)]
    async fn sh_write(key: &str, parts: &js_sys::Array) -> Result<JsValue, JsValue>;
}

/// The browser can save to a file the user picks.
pub fn supported() -> bool {
    sh_supported()
}

/// Keeps the handles of files dropped on the page from now on.
pub fn watch_drops() {
    sh_watch_drops();
}

/// Asks for files to open, keeping their handles. `None`: this browser has no such picker, or
/// refused to show it (a frame of another site).
pub async fn open(multiple: bool, description: &str, exts: &[String]) -> Option<Vec<web_sys::File>> {
    if !sh_can_open() {
        return None;
    }
    let exts = exts.iter().map(|e| JsValue::from_str(&format!(".{e}"))).collect();
    match sh_open(multiple, description, exts).await {
        // (Closed: nothing was picked.)
        Ok(files) => Some(js_sys::Array::from(&files).iter().filter_map(|f| f.dyn_into().ok()).collect()),
        Err(e) => {
            log::warn!("no file handles here, using a file input: {e:?}");
            None
        }
    }
}

/// Where the file just picked or dropped with this name and size can be written back: only a format
/// that keeps a document's layers.
pub fn claim(name: &str, size: usize) -> Option<String> {
    let ext = std::path::Path::new(name).extension()?.to_string_lossy().to_ascii_lowercase();
    Some(sh_claim(name, size as f64)).filter(|key| !key.is_empty() && matches!(ext.as_str(), "psd" | "psb" | "pcraft"))
}

/// What Save As answered.
pub enum Picked {
    /// The file's key (its handle is kept).
    Name(String),
    /// The user closed the picker.
    Cancelled,
    /// The browser refused (no user gesture left, a sandboxed frame): download instead.
    Unavailable,
}

/// Ask for a file to save `suggested` (a file name) to.
pub async fn pick(suggested: &str) -> Picked {
    let ext = std::path::Path::new(suggested).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let mime = crate::web::mime_for(suggested);
    let description = if ext.is_empty() { String::new() } else { format!("{} file", ext.to_ascii_uppercase()) };
    match sh_pick(suggested, &description, mime, &ext).await {
        Ok(v) => v.as_string().map_or(Picked::Cancelled, Picked::Name),
        Err(e) => {
            log::warn!("Save to device unavailable, downloading instead: {e:?}");
            Picked::Unavailable
        }
    }
}

/// `path` is a key files are kept here under, on this visit or another.
pub fn is_key(path: &str) -> bool {
    path.contains(":/")
}

/// Saves to `path` write a file kept here.
pub fn has(path: &str) -> bool {
    supported() && sh_has(path)
}

/// A save to `path` starts: the browser asks for permission now, while the key press that asked for
/// the save still counts.
pub fn prepare(path: &str) {
    sh_prepare(path);
}

thread_local! {
    static WRITING: Cell<u32> = const { Cell::new(0) };
}

/// A file is being written: leaving the page now would lose it.
pub fn writing() -> bool {
    WRITING.with(Cell::get) > 0
}

/// Write `parts` (Uint8Arrays, Blobs) to the file kept for `path`, and check that all of it is
/// there. On failure the handle is dropped (the next save downloads, or asks again with Save As).
pub async fn write(path: &str, parts: &js_sys::Array) -> Result<(), String> {
    WRITING.with(|w| w.set(w.get() + 1));
    let done = sh_write(path, parts).await;
    WRITING.with(|w| w.set(w.get().saturating_sub(1)));
    done.map(|_| ()).map_err(|e| {
        sh_forget(path);
        e.as_string().or_else(|| js_sys::Reflect::get(&e, &"message".into()).ok().and_then(|m| m.as_string())).unwrap_or_else(|| format!("{e:?}"))
    })
}
