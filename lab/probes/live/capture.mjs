// Lab 55: frames for the "moving anyway" probe. Headless Chrome (throwaway
// profile, 1440x900) over CDP, page.html scenes. Per run, the captures a
// batch of [step 1, step 2] would have, with no input between L0, S, P, P2
// and between N, N2:
//   L0, S   the look's last two settle captures, 100 ms apart (S is what the model sees)
//   P, P2   before step 1, after the model's ~2 s of thinking, 100 ms apart
//   N, N2   350 ms after step 1 (what step 2 is checked on), and 120 ms later
// usage: node capture.mjs OUT [reps]    (ONLY=scene,scene to pick)
import { spawn } from 'node:child_process';
import { mkdirSync, writeFileSync, mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const OUT = process.argv[2];
const REPS = +(process.argv[3] || 3);
const PORT = 9334;
const PAGE = 'file://' + resolve(dirname(fileURLToPath(import.meta.url)), 'page.html');
const SCENES = ['menu', 'dialog_think', 'load', 'button_enable', 'game', 'game_sparse', 'game_menu', 'video', 'video_dialog', 'paint_fill'];

const sleep = ms => new Promise(r => setTimeout(r, ms));
const profile = mkdtempSync(join(tmpdir(), 'live-chrome-'));
const chrome = spawn('google-chrome', ['--headless=new', `--remote-debugging-port=${PORT}`, `--user-data-dir=${profile}`, '--allow-file-access-from-files',
  '--window-size=1440,900', '--no-first-run', '--no-default-browser-check', '--lang=en-US', 'about:blank'], { stdio: 'ignore' });

async function target() {
  for (let i = 0; i < 50; i++) {
    try {
      const page = (await (await fetch(`http://127.0.0.1:${PORT}/json`)).json()).find(t => t.type === 'page');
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
const click = async ([x, y]) => {
  await cdp('Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
  await cdp('Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', clickCount: 1 });
  await cdp('Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', clickCount: 1 });
};

const ONLY = process.env.ONLY ? process.env.ONLY.split(',') : null;
const summary = [];
for (const sc of SCENES.filter(s => !ONLY || ONLY.includes(s))) {
  for (let rep = 0; rep < REPS; rep++) {
    const dir = join(OUT, `${sc}-${rep}`); mkdirSync(dir, { recursive: true });
    const t0 = performance.now(); const at = {};
    const shot = async name => {
      at[name] = Math.round(performance.now() - t0);
      const r = await cdp('Page.captureScreenshot', { format: 'png' });
      writeFileSync(join(dir, `${name}.png`), Buffer.from(r.data, 'base64'));
    };
    await cdp('Page.navigate', { url: `${PAGE}?s=${sc}` });
    await sleep(600);
    const scene = await evaluate('window.scene');
    if (scene.step === 'type') await click(scene.a); // focus the field first
    await sleep(900);
    await shot('L0'); await sleep(100); await shot('S');
    await sleep(2000);
    await shot('P'); await sleep(100); await shot('P2');
    at.step = Math.round(performance.now() - t0);
    if (scene.step === 'click') await click(scene.a);
    else if (scene.step === 'key') { await cdp('Input.dispatchKeyEvent', { type: 'keyDown', key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 }); await cdp('Input.dispatchKeyEvent', { type: 'keyUp', key: 'Tab', code: 'Tab', windowsVirtualKeyCode: 9 }); }
    else await cdp('Input.insertText', { text: 'hello' });
    await sleep(350);
    await shot('N'); await sleep(120); await shot('N2');
    writeFileSync(join(dir, 'meta.json'), JSON.stringify({ scene: sc, rep, ...scene, at }));
    summary.push(`${sc}-${rep}`);
  }
}
console.log(summary.join(' '));
ws.close(); chrome.kill();
