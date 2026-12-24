// Two chapters name their pages alike, and a reload comes between them: a PSD saved to its file is
// recovered with its changes, another "01.psd" gets a file of its own, and Save on the recovered one
// asks where instead of writing over the other. The browser's pickers are stood in for by handles
// that record what is written. Takes over a minute (the autosave).
//
//   CHROME=<chromium> node save-after-reload.mjs <url> <profile dir>
import fs from 'node:fs';
import { chromium } from 'playwright-core';

const [url, profile] = process.argv.slice(2);
const results = [];
const ok = (name, cond, extra = '') => { results.push(cond); console.log(`${cond ? 'PASS' : 'FAIL'} ${name} ${extra}`); };
fs.rmSync(profile, { recursive: true, force: true });
const ctx = await chromium.launchPersistentContext(profile, { executablePath: process.env.CHROME, args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'], viewport: { width: 1200, height: 800 } });
await ctx.addInitScript(() => {
  // (A test's visits aren't counted in the usage statistics.)
  Object.defineProperty(Navigator.prototype, 'globalPrivacyControl', { get: () => true, configurable: true });
  self.__writes = [];
  let files = 0;
  self.showSaveFilePicker = async () => {
    const id = ++files;
    let file = new File([], '01.psd');
    const h = {
      name: '01.psd',
      kind: 'file',
      isSameEntry: async (o) => o === h,
      queryPermission: async () => 'granted',
      getFile: async () => file,
      createWritable: async () => {
        const parts = [];
        return { write: async (d) => { parts.push(d); }, abort: async () => {}, close: async () => { file = new File(parts, '01.psd'); self.__writes.push(id); } };
      },
    };
    self.__picks = id;
    return h;
  };
});
const p = await ctx.newPage();
const req = (m, pr = {}) => p.evaluate(([m, pr]) => self.photocraft.request(m, pr).then((r) => r, (e) => ({ err: String(e) })), [m, pr]);
const ex = (command, params = {}) => req('engine.execute', { command, params });
const until = async (f, ms = 120000) => { const t = Date.now(); while (Date.now() - t < ms) { if (await f().catch(() => false)) return true; await p.waitForTimeout(400); } return false; };
const ready = async () => {
  await p.waitForFunction(() => self.photocraft && self.photocraft.request, null, { timeout: 300000 });
  await until(async () => !(await req('engine.commands')).err);
  await p.mouse.click(500, 420);
};
const seen = () => p.evaluate(() => ({ picks: self.__picks || 0, writes: self.__writes }));
const checkpoints = () => p.evaluate(async () => {
  const names = [];
  const root = await (await navigator.storage.getDirectory()).getDirectoryHandle('capishot-recovery', { create: true });
  for await (const [k, h] of root.entries()) if (h.kind === 'directory') for await (const f of h.keys()) if (f.startsWith('descriptor.')) names.push(`${k}/${f}`);
  return names.sort().join();
});

await p.goto(url);
await ready();
await ex('prefs.set', { path: 'fileHandling.autosaveMinutes', value: 1 });
await ex('file.new', { width: 300, height: 400, background: 'white', name: 'chapter 4' });
await p.keyboard.press('Control+Shift+KeyS');
ok('Save As writes the first page', await until(async () => (await seen()).writes.length === 1), JSON.stringify(await seen()));
const before = await checkpoints();
await ex('layer.new.layer', { name: 'changed' });
// (One that was being written as the layer came doesn't have it.)
await p.waitForTimeout(65000);
ok('its changes are kept for a crash', await until(async () => { const now = await checkpoints(); return now && now !== before; }, 150000));

await p.reload();
await ready();
const recovered = async () => ((await ex('layer.list', { flat: true })).layers || []).some((l) => l.name === 'changed');
ok('the page comes back with them', await until(recovered, 60000));
await ex('file.new', { width: 300, height: 400, background: 'white', name: 'chapter 5' });
await p.keyboard.press('Control+Shift+KeyS');
ok('another 01.psd has a file of its own', await until(async () => (await seen()).writes.length === 1), JSON.stringify(await seen()));
await ex('document.activate', { document: 0 });
const back = await recovered();
await p.keyboard.press('Control+KeyS');
await until(async () => (await seen()).writes.length === 2, 30000);
const end = await seen();
ok('Save on the recovered page asks for its file, and leaves the other alone', back && end.picks === 2 && JSON.stringify(end.writes) === '[1,2]', JSON.stringify({ back, ...end }));
await ctx.close();
fs.rmSync(profile, { recursive: true, force: true });
console.log(results.every(Boolean) ? 'ALL PASSED' : 'FAILED');
process.exit(results.every(Boolean) ? 0 : 1);
