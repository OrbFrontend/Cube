// Lab 52: how long pages keep changing after a click or Enter.
// Headless Chrome (throwaway profile, 1440x900), driven over CDP. For each
// scenario: load the start page, let it sit, act, then take screenshots back
// to back for SECS seconds. Frames go to OUT/<scenario>-<rep>/NNN.png with
// times in index.json (ms after the input was sent). analyse.py reads them.
// usage: node capture.mjs OUT [reps] [secs]
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync, mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const OUT = process.argv[2];
const REPS = +(process.argv[3] || 3);
const SECS = +(process.argv[4] || 6);
const PORT = 9333;

const L = re => `[...document.links].filter(a => ${re}.test(a.href))`;
const I = `[...document.querySelectorAll('input[type=text], input[type=search], input:not([type]), textarea')]`;
// pick: a JS expression for candidate elements; text: type it, then Enter.
const SCENARIOS = [
  { name: 'wiki-link', url: 'https://en.wikipedia.org/wiki/Rust_(programming_language)', pick: `${L('/\\/wiki\\/[^:#]+$/')}.filter(a => a.closest('#mw-content-text'))` },
  { name: 'wiki-search', url: 'https://en.wikipedia.org/wiki/Main_Page', pick: `[...document.querySelectorAll('input[name=search]')]`, text: 'Ferris wheel' },
  { name: 'gh-issues', url: 'https://github.com/rust-lang/rust', pick: L('/\\/rust-lang\\/rust\\/issues$/') },
  { name: 'gh-file', url: 'https://github.com/rust-lang/rust', pick: L('/\\/blob\\/[^/]+\\/README\\.md$/') },
  { name: 'hn-comments', url: 'https://news.ycombinator.com/', pick: `[...document.querySelectorAll('.subline a[href^="item?id="]')].slice(-30)` },
  { name: 'rustdoc-link', url: 'https://doc.rust-lang.org/std/', pick: L('/\\/std\\/vec\\/index\\.html$/') },
  { name: 'ddg-search', url: 'https://duckduckgo.com/', pick: I, text: 'rust borrow checker' },
  { name: 'guardian-story', url: 'https://www.theguardian.com/international', pick: L('/theguardian\\.com\\/[a-z-]+\\/20\\d\\d\\/[a-z]{3}\\/\\d\\d\\//') },
  { name: 'lobsters-comments', url: 'https://lobste.rs/', pick: L('/lobste\\.rs\\/s\\/[a-z0-9]+\\/[^/]+$/').slice(0, 10) },
  { name: 'docsrs-search', url: 'https://docs.rs/', pick: I, text: 'serde' },
  { name: 'crates-search', url: 'https://crates.io/', pick: I, text: 'tokio' },
  { name: 'arxiv-abs', url: 'https://arxiv.org/list/cs.CL/recent', pick: L('/arxiv\\.org\\/abs\\//') },
];

const sleep = ms => new Promise(r => setTimeout(r, ms));
const profile = mkdtempSync(join(tmpdir(), 'settle-chrome-'));
const chrome = spawn('google-chrome', ['--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`,
  '--window-size=1440,900', '--no-first-run', '--no-default-browser-check', '--lang=en-US', 'about:blank'], { stdio: 'ignore' });

async function target() {
  for (let i = 0; i < 50; i++) {
    try {
      const list = await (await fetch(`http://127.0.0.1:${PORT}/json`)).json();
      const page = list.find(t => t.type === 'page');
      if (page) return page.webSocketDebuggerUrl;
    } catch {}
    await sleep(200);
  }
  throw new Error('no chrome');
}

const ws = new WebSocket(await target());
await new Promise(r => ws.addEventListener('open', r));
let next = 1; const waiting = new Map();
ws.addEventListener('message', ev => {
  const m = JSON.parse(ev.data);
  if (m.id && waiting.has(m.id)) { const { ok, no } = waiting.get(m.id); waiting.delete(m.id); m.error ? no(new Error(JSON.stringify(m.error))) : ok(m.result); }
});
const cdp = (method, params = {}) => new Promise((ok, no) => { const id = next++; waiting.set(id, { ok, no }); ws.send(JSON.stringify({ id, method, params }));
  setTimeout(() => { if (waiting.delete(id)) no(new Error(`${method} timed out`)); }, 15000); });

await cdp('Page.enable');
await cdp('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
const evaluate = async expr => (await cdp('Runtime.evaluate', { expression: expr, returnByValue: true })).result.value;

async function shot() {
  const r = await cdp('Page.captureScreenshot', { format: 'png' });
  return Buffer.from(r.data, 'base64');
}

async function waitQuiet(maxMs) {
  // Load, then until two shots 500 ms apart are identical (or maxMs).
  const t = Date.now(); let prev = null;
  while (Date.now() - t < maxMs) {
    const s = await shot();
    if (prev && prev.equals(s)) return Date.now() - t;
    prev = s; await sleep(500);
  }
  return -1;
}

const ONLY = process.env.ONLY ? process.env.ONLY.split(',') : null;
const summary = [];
for (const sc of SCENARIOS.filter(s => !ONLY || ONLY.includes(s.name))) {
  for (let rep = 0; rep < REPS; rep++) {
    const dir = join(OUT, `${sc.name}-${rep}`); mkdirSync(dir, { recursive: true });
    try {
      await cdp('Page.navigate', { url: sc.url });
      await sleep(1500);
      const quiet = await waitQuiet(12000);
            const box = await evaluate(`(() => { for (const e of ${sc.pick}) { e.scrollIntoView({block:'center', behavior:'instant'}); const r = e.getBoundingClientRect(); if (r.width > 2 && r.height > 2 && r.top >= 0 && r.bottom <= innerHeight) return {x: r.left + r.width/2, y: r.top + r.height/2}; } return null; })()`);
      if (!box) { const why = await evaluate(`JSON.stringify({title: document.title.slice(0,40), n: (${sc.pick}).length, h: innerHeight})`); summary.push({ run: `${sc.name}-${rep}`, error: 'no target ' + why }); continue; }
      await sleep(800);
      if (sc.text) {
        await cdp('Input.dispatchMouseEvent', { type: 'mousePressed', x: box.x, y: box.y, button: 'left', clickCount: 1 });
        await cdp('Input.dispatchMouseEvent', { type: 'mouseReleased', x: box.x, y: box.y, button: 'left', clickCount: 1 });
        await cdp('Input.insertText', { text: sc.text });
        await sleep(1200);
      }
      const before = await shot(); writeFileSync(join(dir, 'before.png'), before);
      const t0 = performance.now();
      if (sc.text) {
        await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13, text: '\r' });
        await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Enter', code: 'Enter', windowsVirtualKeyCode: 13 });
      } else {
        await cdp('Input.dispatchMouseEvent', { type: 'mouseMoved', x: box.x, y: box.y });
        await cdp('Input.dispatchMouseEvent', { type: 'mousePressed', x: box.x, y: box.y, button: 'left', clickCount: 1 });
        await cdp('Input.dispatchMouseEvent', { type: 'mouseReleased', x: box.x, y: box.y, button: 'left', clickCount: 1 });
      }
      const sent = performance.now() - t0;
      const frames = [];
      let i = 0;
      while (performance.now() - t0 < SECS * 1000) {
        const a = performance.now() - t0;
        const png = await shot();
        const b = performance.now() - t0;
        const f = `${String(i++).padStart(3, '0')}.png`; writeFileSync(join(dir, f), png);
        frames.push({ f, start: Math.round(a), end: Math.round(b) });
      }
      writeFileSync(join(dir, 'index.json'), JSON.stringify({ scenario: sc.name, rep, kind: sc.text ? 'key' : 'click', quiet_before: quiet, sent: Math.round(sent), frames }));
      summary.push({ run: `${sc.name}-${rep}`, frames: frames.length, quiet_before: quiet });
    } catch (e) {
      summary.push({ run: `${sc.name}-${rep}`, error: String(e).slice(0, 120) });
    }
  }
}
console.log(JSON.stringify(summary));
ws.close(); chrome.kill();
