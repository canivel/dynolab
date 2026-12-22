// Discover: find GGUF models on Hugging Face and download them.
import { h, fill, seg, call, invoke, go, bytes, state } from './app.js';

const short = n => n >= 1e6 ? (n / 1e6).toFixed(1) + 'M' : n >= 1e3 ? Math.round(n / 1e3) + 'k' : String(n);
const ago = t => { const d = (Date.now() - new Date(t)) / 864e5; return d < 1 ? 'today' : d < 60 ? `${Math.round(d)} days ago` : d < 730 ? `${Math.round(d / 30.4)} months ago` : `${Math.round(d / 365)} years ago`; };

export function create() {
  let mode = 'hub', query = '', sort = 'popular', results = null, open = null, files = {}, local = [], timer, asked = 0, problem = '';
  const bar = h('div.row.wrap'), active = h('div'), list = h('div'), count = h('span.soft.small');
  const search = h('input', { placeholder: 'Search GGUF models, for example Qwen3', 'aria-label': 'Search', oninput: e => { query = e.target.value; clearTimeout(timer); timer = setTimeout(find, 350); } });
  const el = h('div.page', {}, bar, active, h('div.scroll', {}, list));
  function drawBar() {
    bar.replaceChildren(h('h1', {}, 'Discover'), seg([['hub', 'Search Hub'], ['local', `Downloaded (${local.length})`]], mode, m => { mode = m; drawBar(); draw(); }, 'Source'),
      mode === 'hub' ? h('div.row.grow', {}, search, h('select', { 'aria-label': 'Order', onchange: e => { sort = e.target.value; find(); } }, [['popular', 'Most downloaded'], ['liked', 'Most liked'], ['recent', 'Newest'], ['updated', 'Recently updated']].map(([v, t]) => h('option', { value: v, selected: v === sort }, t))), count) : '');
    search.style.flex = 1;
  }
  async function find() {
    const n = ++asked;
    count.textContent = 'Searching…';
    try { const r = await invoke('hub_search', { query, sort }); if (n !== asked) return; results = r; problem = ''; }
    catch (e) { if (n !== asked) return; results = []; problem = String(e); }
    count.textContent = problem ? '' : `${results.length} models`;
    draw();
  }
  /** Weights plus room to work, against the memory there is. */
  function fit(size) {
    const m = state.status?.machine, gpu = Math.max(0, ...(m?.gpus ?? []).map(g => g.memory_total)), need = size * 1.15;
    return !m ? null : gpu && need < gpu ? ['good', 'fits the GPU'] : need < m.memory_total * 0.8 ? ['soft', gpu ? 'partly on the processor, slower' : 'runs on the processor'] : ['warn', 'too big for this computer'];
  }
  async function toggle(id) {
    open = open === id ? null : id;
    draw();
    if (open && !files[id]) { files[id] = await call('hub_files', { repo: id }) ?? []; draw(); }
  }
  const have = (repo, c) => local.find(m => m.name === c.name && m.path.replaceAll('\\', '/').includes(repo));
  function draw() {
    const going = state.status?.downloads.map(d => d.id) ?? [];
    fill(list, [mode, results, open, files[open], local, going, problem, !!state.status], () => {
      if (mode === 'local') return [local.map(m => h('div.entry', {}, h('div.row', {}, h('div.grow', {}, h('b', {}, m.name), h('div.small.soft.cut', { title: m.path }, `${m.publisher ? m.publisher + ' · ' : ''}${bytes(m.size)} · ${m.path}`)), h('button.primary', { onclick: () => go('Models', m.path) }, 'Use in Models')))),
        !local.length && h('p.soft', {}, 'No downloaded models. Switch to Search Hub to download one.')];
      if (problem) return h('div.empty', {}, h('p.warn', {}, problem), h('button', { onclick: find }, 'Try again'));
      return results?.map(m => h('div.entry', {}, h('div.row', {}, h('div.grow', {}, h('div.row', {}, h('b.cut', {}, m.name), m.vision && h('span.badge', {}, 'vision')),
          h('div.small.soft', {}, [m.author, m.updated && ago(m.updated), `${short(m.downloads)} downloads`, m.likes && `♥ ${short(m.likes)}`].filter(Boolean).join(' · '))),
          h('button.plain', { onclick: () => call('open_repo', { repo: m.id }) }, 'Page'), h('button', { 'aria-expanded': String(open === m.id), onclick: () => toggle(m.id) }, open === m.id ? 'Close' : 'Choose GGUF file')),
        open === m.id && h('div.files', {}, !files[m.id] ? h('p.soft', {}, 'Reading the list of files…') : !files[m.id].length ? h('p.soft', {}, 'No GGUF files here.') : files[m.id].map(c => {
          const f = fit(c.size), mine = have(m.id, c), id = `${m.id}/${c.name}`;
          return h('div.row', {}, h('span.badge', {}, c.quantization ?? 'GGUF'), h('span.grow.cut', { title: c.name }, c.name), f && h('span.small', { class: f[0] }, f[1]), h('span.num.soft', {}, bytes(c.size)),
            mine ? h('button', { onclick: () => go('Models', mine.path) }, 'Use in Models') : h('button', { disabled: going.includes(id), onclick: () => call('download', { repo: m.id, name: c.name }) }, going.includes(id) ? 'Downloading' : 'Download'));
        }))));
    });
  }
  const load = async () => { const r = await call('local_models'); if (r) local = r.models; drawBar(); draw(); };
  const seen = new Set();
  function tick(s) {
    const act = (id, action) => call('download_control', { id, action });
    fill(active, s.downloads, () => s.downloads.length ? h('div.card', {}, h('div.cap', {}, 'Downloads'), s.downloads.map(d => {
      const i = h('i'); i.style.width = `${d.total ? d.done / d.total * 100 : 0}%`;
      return h('div.row', {}, h('div.grow', {}, h('div.row', {}, h('b.cut', {}, d.title), h('span.small.soft.cut', {}, d.detail)), h('div.bar', {}, i)),
        h('span.small.num', { class: d.phase === 'failed' ? 'warn' : 'soft' }, { downloading: `${bytes(d.done)} of ${bytes(d.total)}`, checking: 'Checking the file…', paused: `Paused at ${bytes(d.done)}`, done: 'Done and checked', failed: d.error }[d.phase]),
        d.phase === 'downloading' && h('button', { onclick: () => act(d.id, 'pause') }, 'Pause'), ['paused', 'failed'].includes(d.phase) && h('button', { onclick: () => act(d.id, 'resume') }, 'Resume'),
        h('button.plain', { onclick: () => act(d.id, 'remove'), title: d.phase === 'done' ? 'Clear from this list' : 'Cancel and delete the partial file' }, d.phase === 'done' ? 'Clear' : 'Cancel'));
    })) : null);
    for (const d of s.downloads) if (d.phase === 'done' && !seen.has(d.id)) { seen.add(d.id); load(); }
    draw();
  }
  return { el, tick, show: () => { drawBar(); load(); if (!results) find(); } };
}
