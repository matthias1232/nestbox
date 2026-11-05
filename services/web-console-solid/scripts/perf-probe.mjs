// The performance probe: four console routes measured in the same headless Chromium the smoke
// suite drives, plus the two console screenshots the report puts next to the public site.
//
// Dev tool only: it is not part of the bundle and it never repairs a page. It signs in once with
// LOGIN_EMAIL/LOGIN_PASSWORD, makes `default` the active data center, then for every route in
// ROUTES opens a fresh tab with the cache disabled and records
//
//   domContentLoaded   navigation entry `domContentLoadedEventEnd` in ms
//   load               navigation entry `loadEventEnd` in ms
//   JS chunk           the largest script of the page by bytes on the wire (gzip), with its name
//   heap               performance.memory.usedJSHeapSize after IDLE_MS of no input
//
// Numbers are printed as one Markdown table and written as JSON next to it, so the report quotes
// the run instead of retyping it. Thresholds are deliberately NOT in this file: they belong to
// the report, and a probe that grades itself hides the day a number gets worse.
//
// Usage: node scripts/perf-probe.mjs
// env: LOGIN_EMAIL, LOGIN_PASSWORD, SMOKE_BASE, SMOKE_DESKTOP, PERF_OUT, PERF_IDLE_MS,
//      PERF_SHOTS, CHROME (path to the headless binary), PERF_ONLY (comma-separated route paths)
//
// The screenshots are 1440x900 (device metrics override, not merely a window size) and land in
// PERF_SHOTS as login.png, home.png and website.png.
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';

const BASE = process.env.SMOKE_BASE || 'http://192.168.55.50:8080';
const OUT = process.env.PERF_OUT || '/tmp/cc-perf';
const SHOTS = process.env.PERF_SHOTS || OUT;
const IDLE_MS = Number(process.env.PERF_IDLE_MS || 60000);
// The full Chromium keeps the session cookie; the headless shell build drops it mid-run on this
// box, which the smoke runner documents at length.
const BIN = process.env.CHROME
  || [
    '/home/core/.cache/ms-playwright/chromium-1148/chrome-linux/chrome',
    '/home/core/.cache/ms-playwright/chromium_headless_shell-1148/chrome-linux/headless_shell',
  ].find((candidate) => existsSync(candidate))
  || 'chromium';

const ENV_DEFAULT = '00000000-0000-0000-0000-000000000002';
const DESKTOP = process.env.SMOKE_DESKTOP || '02d0aa5e-8377-479c-9e47-71e0178a4f8d';
const SITE = process.env.PERF_SITE || 'https://nestbox.mmbits.com/';

const ROUTES = [
  { label: '/', path: '/' },
  { label: '/sandboxes/{desktop01}', path: `/sandboxes/${DESKTOP}` },
  { label: '/models', path: '/models' },
  { label: '/traffic', path: '/traffic' },
];
const only = String(process.env.PERF_ONLY || '').split(',').map((part) => part.trim()).filter(Boolean);
const chosen = only.length ? ROUTES.filter((route) => only.includes(route.path)) : ROUTES;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
mkdirSync(OUT, { recursive: true });
mkdirSync(SHOTS, { recursive: true });

// ---- one headless Chromium, driven over CDP (the connection part of smoke.mjs) ----------------
const port = 9400 + Math.floor(Math.random() * 400);
const chrome = spawn(BIN, [
  '--no-sandbox', '--disable-gpu', '--headless', '--hide-scrollbars',
  '--enable-precise-memory-info',
  `--remote-debugging-port=${port}`, '--window-size=1440,900',
  `--user-data-dir=/tmp/nestbox-perf-${port}`, 'about:blank',
], { stdio: ['ignore', 'ignore', 'pipe'] });

let version = null;
for (let i = 0; i < 40 && !version; i += 1) {
  try {
    version = await (await fetch(`http://127.0.0.1:${port}/json/version`)).json();
  } catch {
    await sleep(250);
  }
}
if (!version) {
  console.error('RESULT chrome did not start');
  chrome.kill('SIGKILL');
  process.exit(2);
}

const ws = new WebSocket(version.webSocketDebuggerUrl);
await new Promise((resolve) => { ws.onopen = resolve; });
let id = 0;
const pending = new Map();
const events = [];
ws.onmessage = (message) => {
  const data = JSON.parse(message.data);
  if (data.id && pending.has(data.id)) {
    pending.get(data.id)(data);
    pending.delete(data.id);
  } else if (data.method) {
    events.push(data);
  }
};

function send(method, params = {}, sessionId, timeout = 30000) {
  const next = ++id;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      pending.delete(next);
      reject(new Error(`TIMEOUT ${method}`));
    }, timeout);
    pending.set(next, (data) => {
      clearTimeout(timer);
      resolve(data.result || data.error);
    });
    ws.send(JSON.stringify({ id: next, method, params, sessionId }));
  });
}

const { targetId: firstTarget } = await send('Target.createTarget', { url: 'about:blank' });
const { sessionId: firstSession } = await send('Target.attachToTarget', { targetId: firstTarget, flatten: true });
let targetId = firstTarget;
let sessionId = firstSession;
const s = (method, params, timeout) => send(method, params, sessionId, timeout);
await s('Runtime.enable');
await s('Page.enable');
await s('Network.enable');

/** Open a clean tab and close the previous one, so leftovers of one page cannot skew the next. */
async function freshTab() {
  const previous = { targetId, sessionId };
  const created = await send('Target.createTarget', { url: 'about:blank' });
  targetId = created.targetId;
  const attached = await send('Target.attachToTarget', { targetId, flatten: true });
  sessionId = attached.sessionId;
  await s('Runtime.enable');
  await s('Page.enable');
  await s('Network.enable');
  await send('Target.closeTarget', { targetId: previous.targetId }).catch(() => {});
  return previous;
}

/** Evaluate in the page and return the value. */
async function evaluate(expression) {
  const answer = await s('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
  if (answer.result?.subtype === 'error') throw new Error(answer.result.description);
  if (answer.exceptionDetails) throw new Error(answer.exceptionDetails.text);
  return answer.result?.value;
}

/** Navigate and wait for the load event; a page that never loads is an error, not a number. */
async function open(path) {
  const mark = events.length;
  await s('Page.navigate', { url: new URL(path, BASE).href }, 20000);
  for (let i = 0; i < 80; i += 1) {
    await sleep(250);
    if (events.slice(mark).some((event) => event.method === 'Page.loadEventFired')) return;
  }
  throw new Error(`the page did not finish loading: ${path}`);
}

/** Wait until a selector exists, then a little longer for the first paint to settle. */
async function waitFor(selector, limit = 15000) {
  for (let waited = 0; waited < limit; waited += 250) {
    if (await evaluate(`Boolean(document.querySelector(${JSON.stringify(selector)}))`)) {
      await sleep(600);
      return;
    }
    await sleep(250);
  }
  throw new Error(`the page never showed ${selector}`);
}

/** Sign in through the API; the cookie stays in the profile for the following navigations. */
async function signIn(email, password) {
  if (!email || !password) throw new Error('a sign-in needs LOGIN_EMAIL and LOGIN_PASSWORD');
  await open('/favicon.ico');
  await sleep(500);
  const answer = await evaluate(
    `fetch('/api/v1/auth/login',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({email:${JSON.stringify(email)},password:${JSON.stringify(password)}})}).then(r=>r.json().then(j=>r.status+':'+(j.csrf_token||'')))`,
  );
  const [status, csrf] = String(answer || '').split(':');
  console.log(status === '200' ? 'LOGIN ok' : `LOGIN status ${status}`);
  if (status !== '200') throw new Error(`sign-in failed with ${status}`);
  if (csrf) {
    await evaluate(
      `fetch('/api/v1/users/me/tours/shell-v1',{method:'PUT',headers:{'x-csrf-token':${JSON.stringify(csrf)}}}).then(()=>true).catch(()=>true)`,
    ).catch(() => {});
  }
}

/** Make `default` the active data center, so the routes show the sandboxes the plan names. */
async function pinDefaultEnvironment() {
  await open('/');
  await waitFor('.cc-context-bar select', 20000).catch(() => {});
  for (let attempt = 0; attempt < 6; attempt += 1) {
    const state = await evaluate(`(() => {
      const select = document.querySelector('.cc-context-bar select');
      if (!select) return 'missing';
      if (select.value === ${JSON.stringify(ENV_DEFAULT)}) return 'ok';
      const option = [...select.options].find((entry) => entry.value === ${JSON.stringify(ENV_DEFAULT)});
      if (!option) return 'no-option';
      select.value = ${JSON.stringify(ENV_DEFAULT)};
      select.dispatchEvent(new Event('change', { bubbles: true }));
      return 'switched';
    })()`);
    if (state === 'ok' || state === 'switched') {
      await sleep(1500);
      return;
    }
    await sleep(1000);
  }
  console.log('WARN the data center select never offered `default`');
}

/** One 1440x900 PNG of the current tab, and the layout numbers the visual checklist asks for. */
async function screenshot(name) {
  await s('Emulation.setDeviceMetricsOverride', { width: 1440, height: 900, deviceScaleFactor: 1, mobile: false });
  const layout = await evaluate(
    `({ inner: innerWidth, scroll: document.documentElement.scrollWidth })`,
  );
  const shot = await s('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false }, 30000);
  const file = `${SHOTS}/${name}`;
  writeFileSync(file, Buffer.from(shot.data, 'base64'));
  console.log(`SHOT ${file} (innerWidth ${layout.inner}, scrollWidth ${layout.scroll})`);
  return file;
}

const kb = (bytes) => Math.round((Number(bytes) || 0) / 1024);
const mb1 = (bytes) => ((Number(bytes) || 0) / (1024 * 1024)).toFixed(1);

/** The numbers of one route, measured on a fresh tab with an empty cache. */
async function measure(route) {
  await freshTab();
  await s('Network.setCacheDisabled', { cacheDisabled: true });
  await open(route.path);
  await sleep(800);
  const page = await evaluate(`(() => {
    const nav = performance.getEntriesByType('navigation')[0] || {};
    const scripts = performance.getEntriesByType('resource')
      .filter((entry) => /\\.js(\\?|$)/.test(entry.name))
      .map((entry) => ({
        name: entry.name.split('/').pop(),
        wire: entry.encodedBodySize || entry.transferSize || 0,
        body: entry.decodedBodySize || 0,
      }))
      .sort((a, b) => b.wire - a.wire);
    return {
      domContentLoaded: Math.round(nav.domContentLoadedEventEnd || 0),
      load: Math.round(nav.loadEventEnd || 0),
      chunks: scripts.length,
      jsWire: scripts.reduce((sum, entry) => sum + entry.wire, 0),
      largest: scripts[0] || null,
      gzip: Boolean(scripts[0]) && scripts[0].wire > 0 && scripts[0].wire < scripts[0].body,
    };
  })()`);
  await sleep(Math.max(0, IDLE_MS));
  const heap = await evaluate(
    `(performance.memory && performance.memory.usedJSHeapSize) || 0`,
  );
  return { ...page, heapBytes: heap };
}

// ---- run --------------------------------------------------------------------------------------
const results = [];

// The sign-in form only exists for a visitor without a session, so it is the first picture.
await freshTab();
await open('/');
await waitFor('.lp-form');
await screenshot('login.png');

await signIn(process.env.LOGIN_EMAIL, process.env.LOGIN_PASSWORD);
await pinDefaultEnvironment();
await open('/');
await waitFor('.cc-context-bar');
await screenshot('home.png');

for (const route of chosen) {
  process.stdout.write(`- ${route.path} … `);
  try {
    const measured = await measure(route);
    results.push({ route: route.label, path: route.path, ...measured });
    const chunk = measured.largest
      ? `${kb(measured.largest.wire)} kB ${measured.largest.name}`
      : 'none';
    console.log(`DCL ${measured.domContentLoaded} ms, load ${measured.load} ms, ${chunk}, heap ${mb1(measured.heapBytes)} MB`);
  } catch (error) {
    results.push({ route: route.label, path: route.path, error: error.message });
    console.log(`FAIL ${error.message}`);
  }
}

// The public site, for the visual comparison; it is another origin, so it gets its own tab.
await freshTab();
await open(SITE);
await sleep(1500);
await screenshot('website.png');

const stamp = new Date().toISOString().replace(/[:.]/g, '-');
const json = { base: BASE, site: SITE, idleMs: IDLE_MS, at: stamp, results };
writeFileSync(`${OUT}/perf-${stamp}.json`, `${JSON.stringify(json, null, 2)}\n`);
writeFileSync(`${OUT}/perf-latest.json`, `${JSON.stringify(json, null, 2)}\n`);

console.log('\n| Route | domContentLoaded | load | Largest JS chunk (gzip) | Heap after idle |');
console.log('|---|---|---|---|---|');
for (const row of results) {
  if (row.error) {
    console.log(`| \`${row.route}\` | FAIL — ${row.error} | — | — | — |`);
    continue;
  }
  const chunk = row.largest
    ? `${kb(row.largest.wire)} kB \`${row.largest.name}\`${row.gzip ? '' : ' (not gzipped)'}`
    : 'none';
  console.log(`| \`${row.route}\` | ${row.domContentLoaded} ms | ${row.load} ms | ${chunk} | ${mb1(row.heapBytes)} MB |`);
}
if (results.some((row) => row.error)) process.exitCode = 1;

ws.close();
chrome.kill('SIGKILL');
