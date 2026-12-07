// Save As on Android downloads instead of using the browser's save picker (save_handles.js
// `sh_supported`): Android's picker renamed "3.psd" to "3.psd.avif" and left a 0-byte file.
// Desktop Chrome keeps the picker. No build needed: the module is loaded on a stand-in page.
//
//   CHROME=<chromium> node save-picker-android.mjs
import { readFileSync } from 'node:fs';
import { chromium } from 'playwright-core';

const mod = readFileSync(new URL('../../../apps/photocraft-web/src/save_handles.js', import.meta.url), 'utf8');
const b = await chromium.launch({ executablePath: process.env.CHROME });
const results = [];
const ok = (n, c, e = '') => { results.push(c); console.log(`${c ? 'PASS' : 'FAIL'} ${n} ${e}`); };
const supported = async (userAgent) => {
  const ctx = await b.newContext({ userAgent });
  await ctx.route('https://capishot.test/**', (r) => r.request().url().endsWith('/sh.js')
    ? r.fulfill({ contentType: 'text/javascript', body: mod })
    : r.fulfill({ contentType: 'text/html', body: '<!doctype html><html><body></body></html>' }));
  const p = await ctx.newPage();
  await p.goto('https://capishot.test/');
  // The picker exists in both, as in Chrome (desktop) and Chrome for Android.
  const v = await p.evaluate(async () => { self.showSaveFilePicker = async () => ({}); return (await import('/sh.js')).sh_supported(); });
  await ctx.close();
  return v;
};
ok('Android Chrome: saves download, no picker', (await supported('Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Mobile Safari/537.36')) === false);
ok('Windows Chrome: Save As uses the picker', (await supported('Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36')) === true);
await b.close();
process.exit(results.every(Boolean) ? 0 : 1);
