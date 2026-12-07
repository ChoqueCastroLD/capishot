// Save to device (save_handles.rs): Save As asks the browser for a file (File System Access API,
// `showSaveFilePicker`) where it has one, and the handle is kept by the name it got, so the next
// File › Save of that document writes the same file in place instead of downloading a new copy.
// Elsewhere (Firefox, Safari, browsers without the API) nothing changes: saves download.
// Nothing runs at import time (the worker pool imports this module too).
const handles = new Map();

// Not on Android: there the picker is the system's "create document" screen, which names the
// file by the last type it was offered ("3.psd" came back as "3.psd.avif"), creates it empty at
// once, and the write that follows fails, leaving a 0-byte file. Saves download there instead.
export function sh_supported() {
  const ua = self.navigator || {};
  const android = (ua.userAgentData && ua.userAgentData.platform === 'Android') || /Android/i.test(ua.userAgent || '');
  return !android && typeof self.showSaveFilePicker === 'function' && self.isSecureContext !== false;
}

// The formats Save As offers besides the suggested one, in the browser's "Save as type" list:
// picking one there changes the name's extension, and the extension picks the format.
const SAVE_TYPES = [
  ['Photoshop (PSD)', 'image/vnd.adobe.photoshop', 'psd'],
  ['PNG', 'image/png', 'png'],
  ['JPEG', 'image/jpeg', 'jpg'],
  ['WebP', 'image/webp', 'webp'],
  ['AVIF', 'image/avif', 'avif'],
  ['TIFF', 'image/tiff', 'tif'],
  ['GIF', 'image/gif', 'gif'],
  ['BMP', 'image/bmp', 'bmp'],
];

// Asks for a file named like `suggested`; resolves to the chosen file's name, `null` when the
// user cancelled, or throws when the browser refused (no user gesture, a sandboxed frame).
export async function sh_pick(suggested, description, mime, ext) {
  const opts = { suggestedName: suggested };
  if (ext) {
    opts.types = [{ description, accept: { [mime]: ['.' + ext] } }];
    const same = (e) => e === ext || (ext === 'jpeg' && e === 'jpg') || (ext === 'tiff' && e === 'tif');
    for (const [d, m, e] of SAVE_TYPES) if (!same(e)) opts.types.push({ description: d, accept: { [m]: ['.' + e] } });
  }
  try {
    const handle = await self.showSaveFilePicker(opts);
    handles.set(handle.name, handle);
    return handle.name;
  } catch (e) {
    if (e && e.name === 'AbortError') return null;
    throw e;
  }
}

export function sh_has(name) {
  return handles.has(name);
}

export function sh_forget(name) {
  handles.delete(name);
}

// Writes `parts` (Uint8Arrays) to the kept file `name`, streamed one part at a time; the file is
// replaced only when the write completes (the browser writes a temporary file, then swaps it in).
export async function sh_write(name, parts) {
  const handle = handles.get(name);
  if (!handle) throw new Error('no file handle for ' + name);
  if (handle.queryPermission && (await handle.queryPermission({ mode: 'readwrite' })) !== 'granted') {
    const p = handle.requestPermission ? await handle.requestPermission({ mode: 'readwrite' }) : 'denied';
    if (p !== 'granted') throw new Error('permission to write ' + name + ' was not granted');
  }
  const w = await handle.createWritable();
  try {
    for (let i = 0; i < parts.length; i++) await w.write(parts[i]);
    await w.close();
  } catch (e) {
    try { await w.abort(); } catch (_) {}
    throw e;
  }
}
