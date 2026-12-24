// Files on the user's disk (save_handles.rs), where the browser has the File System Access API
// (Chrome, Edge and Opera on a computer): File › Open, a drop and Save As hand over a handle, kept
// under a key of its own, and File › Save of that document writes the same file in place instead
// of downloading another copy. Elsewhere (Firefox, Safari) nothing changes: saves download.
// Nothing runs at import time (the worker pool imports this module too).
// Only for this visit: IndexedDB would keep them for the documents recovered after a reload, but
// reading one back in a private window closed the whole browser (Chromium 153, 2026-12-24).
const handles = new Map();
// Files picked or dropped, until the app opens them: `{ name, size, key }`.
let handed = [];
// The answers to `sh_prepare`, until the write that asked reads them.
const allowed = new Map();
// The last write asked for each key: the next one waits for it, so the newest page is what stays.
const writes = new Map();
let count = 0;
// This visit to the page: its keys are in no other's, whose documents may have been recovered here.
let visit = '';

// Not on Android: there the picker is the system's "create document" screen, which names the
// file by the last type it was offered ("3.psd" came back as "3.psd.avif"), creates it empty at
// once, and the write that follows fails, leaving a 0-byte file. Saves download there instead.
export function sh_supported() {
  const ua = self.navigator || {};
  const android = (ua.userAgentData && ua.userAgentData.platform === 'Android') || /Android/i.test(ua.userAgent || '');
  return !android && typeof self.showSaveFilePicker === 'function' && self.isSecureContext !== false;
}

// The key `handle` is kept under, a path in a drive of its own (`mjk3f2a-3:/01.psd`): every chapter
// names its pages alike, and the folder isn't known. The same file again takes the key it has. A page
// recovered after a reload still says the key it had: no file opened since may have that one, or
// saving the page would write over it.
async function keep(handle) {
  let key;
  for (const [k, h] of handles) {
    if (h.name === handle.name && h.isSameEntry && (await h.isSameEntry(handle))) key = k;
  }
  visit = visit || Date.now().toString(36) + Math.floor(Math.random() * 1296).toString(36);
  key = key || `${visit}-${++count}:/${handle.name}`;
  handles.set(key, handle);
  return key;
}

async function hand(file, handle) {
  const key = await keep(handle);
  handed.push({ name: file.name, size: file.size, key });
  // (What the app never opens as a document, an image placed on the page, isn't asked for.)
  handed = handed.slice(-1000);
}

// Asks for files to open: resolves to them, `null` when the user cancelled, or throws when the
// browser refused (a frame of another site).
export async function sh_open(multiple, description, exts) {
  const types = [{ description, accept: { 'application/octet-stream': exts } }];
  try {
    const picked = await self.showOpenFilePicker({ multiple, types });
    const files = await Promise.all(picked.map((h) => h.getFile()));
    for (let i = 0; i < files.length; i++) await hand(files[i], picked[i]);
    return files;
  } catch (e) {
    if (e && e.name === 'AbortError') return null;
    throw e;
  }
}

export function sh_can_open() {
  return sh_supported() && typeof self.showOpenFilePicker === 'function';
}

// Keeps the handles of files dropped on the page (they can only be asked for in the event).
export function sh_watch_drops() {
  self.addEventListener('drop', (e) => {
    if (!sh_supported() || !e.dataTransfer) return;
    for (const item of e.dataTransfer.items) {
      const file = item.kind === 'file' && item.getAsFileSystemHandle && item.getAsFile();
      if (file) item.getAsFileSystemHandle().then((h) => (h && h.kind === 'file' ? hand(file, h) : null)).catch(() => {});
    }
  }, true);
}

// The key of the file last picked or dropped with this name and size, once; '' without one.
export function sh_claim(name, size) {
  for (let i = handed.length - 1; i >= 0; i--) {
    if (handed[i].name === name && handed[i].size === size) return handed.splice(i, 1)[0].key;
  }
  return '';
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

// Asks for a file named like `suggested`; resolves to the chosen file's key, `null` when the
// user cancelled, or throws when the browser refused (no user gesture, a sandboxed frame).
export async function sh_pick(suggested, description, mime, ext) {
  const opts = { suggestedName: suggested };
  if (ext) {
    opts.types = [{ description, accept: { [mime]: ['.' + ext] } }];
    const same = (e) => e === ext || (ext === 'jpeg' && e === 'jpg') || (ext === 'tiff' && e === 'tif');
    for (const [d, m, e] of SAVE_TYPES) if (!same(e)) opts.types.push({ description: d, accept: { [m]: ['.' + e] } });
  }
  try {
    return await keep(await self.showSaveFilePicker(opts));
  } catch (e) {
    if (e && e.name === 'AbortError') return null;
    throw e;
  }
}

export function sh_has(key) {
  return handles.has(key);
}

export function sh_forget(key) {
  handles.delete(key);
}

async function ask(handle) {
  const mode = { mode: 'readwrite' };
  if (!handle.queryPermission || (await handle.queryPermission(mode)) === 'granted') return true;
  return !!handle.requestPermission && (await handle.requestPermission(mode)) === 'granted';
}

// A save to `key` starts: asks for the permission to write a file that was only opened, now that
// the browser still counts the key press that asked for the save. The encoder takes longer.
export function sh_prepare(key) {
  const handle = handles.get(key);
  if (handle) allowed.set(key, ask(handle).catch(() => false));
}

const bytes = (part) => part.size ?? part.byteLength;

// Writes `parts` (Uint8Arrays or Blobs) to the kept file `key`. The browser writes a temporary file
// and swaps it in when it is complete, so a write that fails leaves the file as it was. It is read
// back: a save counts once the whole of it is on the disk.
export function sh_write(key, parts) {
  const before = writes.get(key) || Promise.resolve();
  const mine = before.catch(() => {}).then(() => put(key, parts));
  writes.set(key, mine);
  return mine;
}

async function put(key, parts) {
  const handle = handles.get(key);
  if (!handle) throw new Error('no file handle for ' + key);
  const may = allowed.get(key) || ask(handle);
  allowed.delete(key);
  if (!(await may)) throw new Error('permission to write ' + handle.name + ' was not granted');
  const size = parts.reduce((n, p) => n + bytes(p), 0);
  let error;
  for (let attempt = 0; attempt < 2; attempt++) {
    try {
      const w = await handle.createWritable();
      try {
        for (const part of parts) await w.write(part);
        await w.close();
      } catch (e) {
        try { await w.abort(); } catch (_) {}
        throw e;
      }
      const wrote = (await handle.getFile()).size;
      if (wrote === size) return;
      error = new Error(`${wrote} of ${size} bytes were written`);
    } catch (e) {
      error = e;
    }
  }
  // Save As leaves an empty file from the moment its name is chosen: left there, it would pass for
  // the page.
  try {
    if ((await handle.getFile()).size === 0) await handle.remove();
  } catch (_) {}
  throw error;
}
