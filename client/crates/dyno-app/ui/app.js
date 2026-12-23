// The window's frame: tabs, polling and the helpers every screen uses.
const { invoke, Channel } = window.__TAURI__.core;
export { invoke, Channel };

/** Build an element. Strings always become text, never markup. */
export function h(tag, props, ...kids) {
  const [name, ...cls] = tag.split('.');
  const el = document.createElement(name || 'div');
  if (cls.length) el.className = cls.join(' ');
  for (const [k, v] of Object.entries(props ?? {})) {
    if (v == null || v === false) continue;
    if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'class') el.className += ' ' + v;
    else if (k in el && !k.startsWith('aria') && k !== 'list') el[k] = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  add(el, kids);
  return el;
}
function add(el, kids) {
  for (const k of kids.flat(Infinity)) if (k != null && k !== false) el.append(k);
}
export function svg(tag, props, ...kids) {
  const el = document.createElementNS('http://www.w3.org/2000/svg', tag);
  for (const [k, v] of Object.entries(props ?? {})) el.setAttribute(k, v);
  el.append(...kids);
  return el;
}
/** Rebuild a part of the page only when what it shows has changed, so typing and scrolling survive polling. */
export function fill(el, key, build) {
  const k = JSON.stringify(key);
  if (el._key === k) return false;
  el._key = k;
  el.replaceChildren();
  add(el, [build()]);
  return true;
}
export const seg = (options, value, pick, label) => h('div.seg', { role: 'group', 'aria-label': label },
  options.map(([id, text]) => h('button', { 'aria-pressed': String(id === value), onclick: () => pick(id) }, text)));
export const cap = t => h('div.cap', {}, t);
export const field = (label, control) => h('label.field', {}, label, control);

export const bytes = n => { if (n == null) return '—'; const u = ['B', 'KB', 'MB', 'GB', 'TB']; let i = 0; while (n >= 1000 && i < 4) { n /= 1000; i++; } return `${i > 2 ? n.toFixed(1) : Math.round(n)} ${u[i]}`; };
export const plural = (n, one, many = one + 's') => `${n} ${n === 1 ? one : many}`;
export const time = ts => new Date(ts).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit', second: '2-digit' });
export const day = ts => new Date(ts).toLocaleString([], { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });
export const lasted = s => s < 90 ? `${Math.round(s)} s` : s < 5400 ? `${Math.round(s / 60)} min` : `${(s / 3600).toFixed(1)} h`;

export const saved = (key, base) => { try { return { ...base, ...JSON.parse(localStorage.getItem(key) ?? '{}') }; } catch { return { ...base }; } };
export const save = (key, v) => localStorage.setItem(key, JSON.stringify(v));

export function toast(text, bad = false) {
  const close = () => el.remove();
  const el = h('div.toast', { class: bad ? 'bad' : '' }, h('span.grow.text', {}, text), h('button.plain', { onclick: close, 'aria-label': 'Dismiss' }, '✕'));
  document.getElementById('toasts').append(el);
  setTimeout(close, bad ? 12000 : 5000);
}
/** Call the engine; a failure shows as a message instead of vanishing. */
export async function call(name, args) {
  try { return await invoke(name, args); } catch (e) { toast(String(e), true); return undefined; }
}
export function ask(title, text, yes, danger = true) {
  return new Promise(done => {
    const end = v => { d.close(); d.remove(); done(v); };
    const d = h('dialog', { oncancel: () => end(false) }, h('div.col', {}, h('h2', {}, title), h('p.soft', {}, text),
      h('div.row', {}, h('div.spacer'), h('button', { onclick: () => end(false) }, 'Cancel'), h('button', { class: danger ? 'danger' : 'primary', onclick: () => end(true) }, yes))));
    document.body.append(d);
    d.showModal();
  });
}

export const state = { status: null, tab: localStorage.getItem('tab') ?? 'Agents' };
/** Where deleted things go. */
export const bin = () => state.status?.os === 'windows' ? 'the Recycle Bin' : 'the trash';
/** The model this app is running, as something an audit or a chat can use. */
export const running = () => state.status?.server.phase === 'running' ? { base: `http://127.0.0.1:${state.status.server.port}/v1`, model: state.status.server.model } : null;

const loaders = { Agents: './agents.js', Evals: './evals.js', Lab: './later.js', Execution: './later.js', Models: './models.js', Discover: './discover.js',
  Browser: './later.js', Router: './later.js', Pools: './pools.js', Performance: './performance.js', Chat: './chat.js' };
const pages = {};
let page, before = 'Agents';

export async function go(tab, detail) {
  if (!loaders[tab]) tab = 'Agents';
  if (tab === 'Chat' && state.tab !== 'Chat') before = state.tab;
  state.tab = tab;
  localStorage.setItem('tab', tab);
  const module = await import(loaders[tab]);
  if (state.tab !== tab) return;
  page = pages[tab] ??= module.create(tab);
  page.show?.(detail);
  document.getElementById('screen').replaceChildren(page.el);
  drawTop();
  if (state.status) page.tick?.(state.status);
}

const TABS = ['Agents', 'Evals', 'Lab', 'Execution', 'Models', 'Discover', 'Browser', 'Router', 'Pools', 'Performance'];
function mark() {
  return svg('svg', { viewBox: '0 0 64 64', 'aria-hidden': 'true' },
    ...[[12, 27, 25], [23, 17, 35], [34, 10, 42], [45, 22, 30]].map(([x, y, height]) => svg('rect', { x, y, width: 7, height, rx: 3, fill: 'var(--accent)' })));
}
function drawTop() {
  const s = state.status, chat = state.tab === 'Chat', phase = s?.server.phase;
  const text = { running: 'Runtime active', starting: 'Starting model…', failed: 'Model failed' }[phase] ?? 'No runtime';
  fill(document.getElementById('top'), [state.tab, s?.version, phase, s?.job.running], () => [
    h('div.brand', { title: `Dyno Lab ${s?.version ?? ''}` }, mark(), s ? 'v' + s.version.replace('-preview.', 'p') : ''),
    h('nav.tabs', { 'aria-label': 'Screens' }, TABS.map(t => h('button', { 'aria-current': t === state.tab ? 'page' : null, onclick: () => go(t) }, t, t === 'Agents' && s?.job.running ? ' ●' : ''))),
    h('div.spacer'),
    h('button.row', { onclick: () => go('Models'), title: s?.server.model || 'Start a model in Models' }, h('span.dot', { class: { running: 'on', starting: 'pulse', failed: 'bad' }[phase] ?? '' }), text),
    h('button.primary', { onclick: () => go(chat ? before : 'Chat'), title: 'Ctrl+J' }, chat ? '‹ Back' : 'Chat'),
  ]);
}
addEventListener('keydown', e => {
  if (e.ctrlKey && e.key.toLowerCase() === 'j') { e.preventDefault(); go(state.tab === 'Chat' ? before : 'Chat'); }
  if (e.ctrlKey && e.key >= '0' && e.key <= '9') { e.preventDefault(); go(TABS[(Number(e.key) + 9) % 10]); }
});
// Right-clicking shows the browser's own menu, which has nothing useful outside text.
addEventListener('contextmenu', e => { if (!getSelection().toString() && !e.target.closest('input,textarea')) e.preventDefault(); });

let last;
async function poll() {
  try {
    const s = state.status = await invoke('status');
    if (last?.server.phase !== s.server.phase && s.server.phase === 'failed') toast(s.server.error, true);
    if (last?.job.running && !s.job.running && s.job.error) toast(s.job.error, true);
    last = s;
    drawTop();
    if (!document.hidden) await page?.tick?.(s);
  } catch (e) { console.error(e); }
  setTimeout(poll, 1000);
}
// Not awaited: the screens import this file, so waiting here would wait forever.
go(state.tab);
poll();
