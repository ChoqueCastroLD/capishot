// Saving to the user's own files (save_handles.js) in a real browser, with the origin's private
// files standing in for the disk: what the pickers answer behaves as Chrome's does (Save As empties
// the file as soon as it is named). A write that fails, is cut short or isn't allowed never passes
// for a save nor leaves an empty file, and two pages with one name, in two folders or from before a
// reload, don't mix.
// No build needed: the module is loaded on a stand-in page.
//
//   CHROME=<chromium> node save-handles.mjs
import { readFileSync } from 'node:fs';
import { chromium } from 'playwright-core';

const mod = readFileSync(new URL('../../../apps/photocraft-web/src/save_handles.js', import.meta.url), 'utf8');
const b = await chromium.launch({ executablePath: process.env.CHROME });
const p = await (await b.newContext()).newPage();
await p.route('https://capishot.test/**', (r) => r.request().url().endsWith('/sh.js')
  ? r.fulfill({ contentType: 'text/javascript', body: mod })
  : r.fulfill({ contentType: 'text/html', body: '<!doctype html><html><body></body></html>' }));
await p.goto('https://capishot.test/');
const results = await p.evaluate(async () => {
  const S = await import('/sh.js');
  const out = [];
  const is = (name, got, want) => out.push([JSON.stringify(got) === JSON.stringify(want), name, JSON.stringify(got)]);
  const root = await navigator.storage.getDirectory();
  const folder = (n) => root.getDirectoryHandle(n, { create: true });
  const file = async (dir, name, text) => {
    const h = await (await folder(dir)).getFileHandle(name, { create: true });
    const w = await h.createWritable(); await w.write(text ?? ''); await w.close();
    return h;
  };
  const read = async (dir, name) => {
    try { return await (await (await (await folder(dir)).getFileHandle(name)).getFile()).text(); } catch (e) { return e.name; }
  };
  const blob = (t) => [new Blob([t])];
  const tried = (f) => f.then(() => 'written', (e) => String(e.message || e));
  let answer;
  self.showSaveFilePicker = async () => answer;
  self.showOpenFilePicker = async () => answer;
  const saveAs = async (dir, name) => { answer = await file(dir, name); return S.sh_pick(name, 'PSD file', 'image/vnd.adobe.photoshop', 'psd'); };

  let key = await saveAs('ch4', '01.psd');
  await S.sh_write(key, blob('page'));
  is('Save As writes the file', await read('ch4', '01.psd'), 'page');
  await Promise.all([S.sh_write(key, blob('older')), S.sh_write(key, blob('newest'))]);
  is('the newest of two saves stays', await read('ch4', '01.psd'), 'newest');

  key = await saveAs('ch4', '02.psd');
  answer.createWritable = async () => { throw new DOMException('the disk is full', 'QuotaExceededError'); };
  is('a failed Save As says why', await tried(S.sh_write(key, blob('page'))), 'the disk is full');
  is('and leaves no empty file', await read('ch4', '02.psd'), 'NotFoundError');

  key = await saveAs('ch4', '03.psd');
  const real = answer.createWritable.bind(answer);
  let cut = 1;
  answer.createWritable = async () => { const w = await real(); if (cut-- > 0) w.write = async () => {}; return w; };
  await S.sh_write(key, blob('whole page'));
  is('a file cut short is written again', await read('ch4', '03.psd'), 'whole page');

  answer = [await file('ch4', '04.psd', 'four'), await file('ch5', '04.psd', 'fourth')];
  const picked = await S.sh_open(true, 'All', ['.psd']);
  is('Open hands the files over', picked.map((f) => f.size), [4, 6]);
  const keys = [S.sh_claim('04.psd', 4), S.sh_claim('04.psd', 6)];
  is('one name in two folders is two files', [keys[0] !== keys[1], S.sh_claim('04.psd', 4)], [true, '']);
  await S.sh_write(keys[0], blob('cleaned'));
  is('Save writes its own', [await read('ch4', '04.psd'), await read('ch5', '04.psd')], ['cleaned', 'fourth']);
  answer[1].queryPermission = async () => 'prompt';
  answer[1].requestPermission = async () => 'denied';
  S.sh_prepare(keys[1]);
  is('not allowed, the file stays', [await tried(S.sh_write(keys[1], blob('x'))), await read('ch5', '04.psd')], ['permission to write 04.psd was not granted', 'fourth']);

  answer = [await (await folder('ch4')).getFileHandle('04.psd')];
  await S.sh_open(true, 'All', ['.psd']);
  is('the same file again keeps its key', S.sh_claim('04.psd', 7), keys[0]);
  self.showOpenFilePicker = async () => { throw new DOMException('closed', 'AbortError'); };
  is('closing the picker picks nothing', await S.sh_open(true, 'All', ['.psd']), null);
  return out;
});
// A page recovered after a reload has the key it had: a file of that name opened since has another,
// or saving the one would write over the other.
const visit = async () => {
  await p.reload();
  return p.evaluate(async () => {
    const S = await import('/sh.js');
    const h = await (await (await navigator.storage.getDirectory()).getDirectoryHandle('ch5')).getFileHandle('04.psd');
    self.showOpenFilePicker = async () => [h];
    await S.sh_open(true, 'All', ['.psd']);
    return S.sh_claim('04.psd', 6);
  });
};
const [before, now] = [await visit(), await visit()];
results.push([before.endsWith(':/04.psd') && now.endsWith(':/04.psd') && before !== now, 'a reloaded page shares no key with the visit before', `${before}, ${now}`]);
for (const [pass, name, got] of results) console.log(`${pass ? 'PASS' : 'FAIL'} ${name}${pass ? '' : ` got ${got}`}`);
await b.close();
process.exit(results.length && results.every(([pass]) => pass) ? 0 : 1);
