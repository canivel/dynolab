// Models: the GGUF files on this computer, and the one that is running.
import { h, fill, seg, cap, field, call, ask, go, bin, saved, save, bytes, state } from './app.js';

const DEFAULTS = { port: 8971, device: 'gpu', thinking: 'default', mtp: 'default', context: 0, parallel: 1, threads: 0, temperature: null, top_p: null, top_k: null };
const options = saved('launch', DEFAULTS);
let wanted = localStorage.getItem('model');

export function meters(m) {
  if (!m) return null;
  const meter = (label, value, part, detail) => h('div.meter', {}, h('span.soft', {}, label), h('span.num', {}, value), h('div.bar', {}, bar(part)), h('span.small.soft.num', {}, detail ?? ''));
  const bar = f => { const i = h('i'); i.style.width = `${Math.min(100, Math.max(0, f * 100))}%`; return i; };
  return [meter('Processor', Math.round(m.cpu_percent) + '%', m.cpu_percent / 100, `${m.threads} threads`), meter('Memory', bytes(m.memory_used), m.memory_used / m.memory_total, 'of ' + bytes(m.memory_total)),
    m.gpus.map(g => [meter('GPU', g.use_percent + '%', g.use_percent / 100, g.celsius != null ? `${g.celsius} °C` : ''), meter('GPU memory', bytes(g.memory_used), g.memory_used / g.memory_total, 'of ' + bytes(g.memory_total)),
      g.watts != null && meter('GPU power', Math.round(g.watts) + ' W', g.watts / (g.watts_limit || 600), g.watts_limit ? `of ${Math.round(g.watts_limit)} W` : '')])];
}

export function create() {
  const strip = h('div'), list = h('div.scroll'), folders = h('div.col.gap4'), controls = h('div'), launch = h('div'), numbers = h('div.col'), machine = h('div.col');
  let models = [], extra = [], loaded = false;
  const chosen = () => models.find(m => m.path === wanted) ?? models[0];
  const el = h('div.page', {}, strip, h('div.split', {},
    h('aside.side', {}, h('header', {}, cap('GGUF models'), h('div.spacer'), h('button.plain', { onclick: () => load(), title: 'Rescan for models', 'aria-label': 'Rescan for models' }, '↻')), list,
      h('footer.col.gap4', {}, folders, h('button.plain', { onclick: async () => { await call('add_folder'); load(); } }, '+ Add folder…'), h('button.plain', { onclick: () => go('Discover') }, '↓ Download a GGUF…'))),
    h('div.scroll.pad.col.gap18', {}, controls, launch, numbers, h('div.col', {}, cap('Machine'), machine),
      h('p.small.soft', {}, 'GGUF models run with llama.cpp, on an NVIDIA, AMD or Intel GPU or on the processor. The model answers only this computer, on 127.0.0.1. MLX models need a Mac.'))));
  el.style.padding = 0; el.style.gap = 0;

  function drawList(s) {
    const on = ['running', 'starting'].includes(s?.server.phase) ? s.server.path : null;
    fill(list, [models, wanted, on, loaded], () => models.length ? h('div.list', {}, models.map(m => h('button.item', { 'aria-current': String(m.path === chosen()?.path), title: m.path, onclick: () => { wanted = m.path; localStorage.setItem('model', wanted); tick(state.status); } },
      h('span.dot', { class: m.path === on ? 'on' : '' }), h('span.grow', {}, h('div.cut', {}, m.name), h('div.tiny.cut', { class: m.problem ? 'warn' : 'soft' }, [m.publisher, m.problem ?? bytes(m.size)].filter(Boolean).join(' · '))))))
      : h('div.pad.col', {}, h('p.soft', {}, loaded ? 'No GGUF models yet.' : 'Looking for models…'), loaded && h('p.small.soft', {}, 'Dyno looks in its own folder, the Hugging Face and LM Studio folders, and ~/models.')));
    fill(folders, extra, () => extra.map(f => h('div.row.tiny.soft', {}, h('span.cut.grow', { title: f }, f), h('button.plain', { 'aria-label': `Stop looking in ${f}`, title: 'Stop looking here. Nothing is deleted.', onclick: async () => { await call('remove_folder', { folder: f }); load(); } }, '✕'))));
  }
  async function start(m) {
    save('launch', options);
    await call('server_start', { path: m.path, options });
  }
  function drawControls(s) {
    const m = chosen(), v = s?.server, mine = v && v.path === m?.path, busy = v?.phase === 'starting' && mine, on = v?.phase === 'running' && mine;
    const get = s?.downloads.find(d => d.id === 'llama.cpp');
    const note = !m ? 'Pick a model on the left' : on ? `Running${v.device === 'pool' ? ' across two computers' : ''} · OpenAI API on 127.0.0.1:${v.port}` + (v.load_seconds ? ` · loaded in ${v.load_seconds.toFixed(1)} s` : '') : busy ? 'Loading into memory…'
      : get ? `Getting llama.cpp · ${bytes(get.done)} of ${bytes(get.total)}` : v?.phase === 'failed' && mine ? v.error : m.problem ?? [bytes(m.size), m.architecture, m.context && `${m.context.toLocaleString()} token context`, m.mtp && 'MTP', 'ready to start'].filter(Boolean).join(' · ');
    fill(controls, [m, note, busy, on, !!get], () => h('div.row.top', {}, h('div.grow', {}, h('h2.cut', { title: m?.path }, m?.name ?? 'No model selected'), h('p.text', { class: v?.phase === 'failed' && mine ? 'warn' : 'soft' }, note)),
      m && [on ? h('button', { onclick: () => call('server_stop') }, 'Stop') : busy || get ? h('button', { onclick: () => call('server_stop') }, 'Cancel') : h('button.primary', { disabled: !!m.problem, onclick: () => start(m) }, 'Start'),
        h('button', { onclick: () => call('show_model', { path: m.path }) }, 'Show file'),
        h('button.plain.danger', { disabled: on || busy, title: 'Delete', 'aria-label': 'Delete this model', onclick: async () => {
          if (await ask(`Delete ${m.name}?`, `This moves ${bytes(m.size)} to ${bin()}.`, 'Delete')) { await call('delete_model', { path: m.path }); load(); } } }, '✕')]));
    fill(strip, [v?.phase, v?.model, v?.port, mine], () => v?.phase === 'running' && !mine ? h('div.strip.col.gap4', {}, cap('Running now'), h('div.row', {}, h('span.dot.on'), h('b', {}, v.model), h('span.soft', {}, `127.0.0.1:${v.port}`), h('div.spacer'), h('button', { onclick: () => call('server_stop') }, 'Stop'))) : null);
  }
  function drawLaunch() {
    const change = (key, v) => { options[key] = v; save('launch', options); };
    const number = (key, min, max, step, base = null) => h('input', { type: 'number', min, max, step, value: options[key] || '', placeholder: 'auto', onchange: e => { const v = e.target.value === '' ? NaN : Number(e.target.value); change(key, v >= min && v <= max ? v : base); e.target.value = options[key] || ''; } });
    launch.replaceChildren(h('details.card', {}, h('summary', {}, h('span.cap', {}, 'Launch options')),
      h('div.fields', {}, field('Run on', seg([['gpu', 'GPU'], ['cpu', 'Processor']], options.device, v => { change('device', v); const open = launch.firstChild.open; drawLaunch(); launch.firstChild.open = open; }, 'Run on')),
        field('Thinking', h('select', { onchange: e => change('thinking', e.target.value) }, [['default', 'Model default'], ['on', 'On'], ['off', 'Off']].map(([v, t]) => h('option', { value: v, selected: options.thinking === v }, t)))),
        field('Draft ahead (MTP)', h('select', { onchange: e => change('mtp', e.target.value) }, [['default', 'Automatic'], ['on', 'On'], ['off', 'Off']].map(([v, t]) => h('option', { value: v, selected: options.mtp === v }, t)))),
        field('Port', h('input', { type: 'number', min: 1024, max: 65535, value: options.port, onchange: e => { const v = Number(e.target.value); if (v >= 1024 && v <= 65535) change('port', v); e.target.value = options.port; } })),
        field('Context (tokens)', number('context', 512, 1048576, 1024, 0)), field('Requests at once', number('parallel', 1, 16, 1, 1)), field('Processor threads', number('threads', 1, 256, 1, 0)),
        field('Temperature', number('temperature', 0, 2, 0.05)), field('Top-p', number('top_p', 0.05, 1, 0.05)), field('Top-k', number('top_k', 1, 200, 1))),
      h('p.small.soft', { style: 'margin-top: 12px' }, 'These apply the next time a model starts. Automatic context is the model’s own, up to 65,536 tokens, and less if the GPU is short of memory. Drafting ahead makes models with an MTP layer write faster. Automatic uses it with Qwen4, where it’s tested; choose On to try it with another.')));
  }
  function drawNumbers(s) {
    const on = s?.server.phase === 'running', t = s?.server.stats;
    const big = (value, unit, text) => h('div.stat', {}, h('b', {}, value, h('small', {}, unit)), h('span.small.soft', {}, text));
    fill(numbers, on ? t : 0, () => [cap('Throughput'), on ? h('div.tiles', {}, big(t.last_tokens_per_second ? t.last_tokens_per_second.toFixed(1) : '—', 'tok/s', 'writing, last measured'), big(t.last_prompt_per_second ? Math.round(t.last_prompt_per_second) : '—', 'tok/s', 'reading the prompt'),
      big(t.generated.toLocaleString(), '', 'tokens written'), big(t.active, '', 'active requests')) : h('p.soft', {}, 'Start the model to measure it. The numbers come from llama.cpp itself.')]);
  }
  function tick(s) { drawList(s); drawControls(s); drawNumbers(s); fill(machine, s?.machine, () => meters(s?.machine)); }
  async function load() { const r = await call('local_models'); loaded = true; if (r) { models = r.models; extra = r.folders; } tick(state.status); }
  drawLaunch();
  return { el, tick, show: path => { if (path) { wanted = path; localStorage.setItem('model', path); } load(); } };
}
