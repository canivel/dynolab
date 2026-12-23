// Pools: share this computer's GPU, or run a model across this one and another's.
import { h, fill, seg, cap, field, call, ask, go, toast, bytes, day, saved, save, state } from './app.js';

const pick = saved('pool', { network: null, side: 'share', gpu: '', lead: '', worker: null, model: null, context: 0 });
const keep = () => save('pool', pick);

export function create() {
  const head = h('div.row.gap18.wrap'), left = h('div.col.gap18'), right = h('div.col.gap18');
  const el = h('div.page', {}, head, h('div.scroll', {}, h('div.setup', {}, left, right)));
  let setup, models = [], near = null, busy = '';
  const lan = () => setup?.networks.find(n => n.address === pick.network) ?? setup?.networks[0];
  const open = () => setup && lan() && setup.access?.private.includes(lan().index);
  const again = () => tick(state.status);
  /** One thing at a time; its buttons are off meanwhile. */
  async function doing(what, work) { if (busy) return; busy = what; again(); try { await work(); } finally { busy = ''; again(); } }
  async function load() {
    const [s, m] = await Promise.all([call('pool_setup'), call('local_models')]);
    if (s) setup = s;
    if (m) models = m.models.filter(x => !x.problem);
    again();
  }

  function drawHead() {
    fill(head, [pick.side, lan(), setup?.networks], () => [h('h1', {}, 'Pools'),
      seg([['share', 'Share this GPU'], ['lead', 'Use another computer’s GPU']], pick.side, v => { pick.side = v; keep(); again(); }, 'Pools'), h('div.spacer'),
      setup?.networks.length > 0 && h('label.row.small.soft', {}, 'Network', h('select', { onchange: e => { pick.network = e.target.value; near = null; keep(); again(); } },
        setup.networks.map(n => h('option', { value: n.address, selected: n === lan() }, `${n.name} · ${n.address}`))))]);
  }

  // The code both people compare.
  const question = (code, who, sharing) => h('div.card', { role: 'alertdialog', 'aria-label': 'Compare the codes' }, cap('Compare the codes'), h('p', {}, who),
    h('pre.box.code', {}, code), h('p.small.soft', {}, 'The other screen must show exactly the same code. If it doesn’t, someone else may be answering: press No.'),
    h('div.row', {}, h('button.primary', { onclick: () => answer(sharing, code, true) }, 'Yes, they match'), h('button', { onclick: () => answer(sharing, code, false) }, 'No')));
  const answer = (sharing, code, yes) => call('pool_answer', { sharing, code, yes });

  const gpuField = (value, set) => field('GPU', h('select', { onchange: e => { set(e.target.value); keep(); again(); } },
    [setup.gpus.length ? null : ['', 'This computer’s GPU'], ...setup.gpus.map((g, i) => [i ? g.id : '', `${g.name} · ${bytes(g.memory)}`]), ['cpu', 'Processor (slow)']].filter(Boolean).map(([v, t]) => h('option', { value: v, selected: v === value }, t))));
  const getting = s => { const d = s.downloads.find(d => d.id === 'pool-runtime'); return d ? `Getting the pool runtime · ${bytes(d.done)} of ${bytes(d.total)}` : null; };

  // Asked before anything listens. Otherwise Windows shows its own question, and refusing that blocks the app for good.
  async function allowed() {
    if (!setup.access.allowed) { await call('pool_allow', { network: lan().address }); await load(); }
    return setup.access.allowed;
  }
  const firewall = () => !setup.access.allowed && h('p.small.soft', {}, `Windows will ask you once to let Dyno be reached from ${lan().name}. It covers this app only, and only computers on that network.`);

  /** What stands in the way of using this network, if anything. */
  function trouble() {
    if (!setup) return h('div.card', {}, h('p.soft', {}, 'Looking at your networks…'));
    if (!lan()) return h('div.card', {}, cap('Network'), h('p', {}, 'This computer isn’t on a private network.'), h('p.small.soft', {}, 'Connect it to the same network as the other computer.'), h('button', { onclick: load }, 'Look again'));
    if (setup.problem) return h('div.card', {}, cap('Network'), h('p.warn', {}, setup.problem), h('button', { onclick: load }, 'Try again'));
    if (!open()) return h('div.card', {}, cap('Network'), h('p', {}, `Windows treats ${lan().name} as a public network, so Dyno won’t use it.`),
      h('p.small.soft', {}, 'If this is your own network, open Settings → Network & internet and set it to private.'), h('button', { onclick: load }, 'Look again'));
    return null;
  }

  function drawShare(s) {
    const v = s.pool.share, on = v.phase === 'running', starting = v.phase === 'starting', w = v.pairing, get = getting(s), card = s.machine.gpus.find(g => g.id && g.name === v.gpu) ?? s.machine.gpus[0];
    fill(left, ['share', v.phase, v.note, v.error, v.gpu, v.notice, v.paired, v.connected, w?.code, !!w, get, setup, lan(), pick.gpu, busy], () => trouble() ?? [
      h('div.card', {}, h('div.row', {}, h('span.dot', { class: on ? 'on' : starting ? 'pulse' : v.phase === 'failed' ? 'bad' : '' }), h('h2.grow', {}, on ? `Sharing ${v.gpu}` : starting ? 'Starting…' : 'Not shared'),
        on || starting ? h('button', { onclick: () => stopSharing(v) }, on ? 'Stop sharing' : 'Cancel') : h('button.primary', { disabled: !!busy, onclick: () => doing('share', async () => { if (await allowed()) await call('share_start', { network: lan().address, gpu: pick.gpu }); }) }, 'Share')),
        v.error && h('p.warn.text', {}, v.error),
        starting && h('p.soft', {}, get ?? v.note),
        !on && !starting && [h('div.fields', {}, gpuField(pick.gpu, x => pick.gpu = x)), h('p.small.soft', {}, 'Another computer can then run part of a model on it. Only computers you pair can connect. The first time, Dyno downloads llama.cpp for pools.'), firewall()],
        on && h('p.small.soft', {}, 'Paired computers can connect while this is on. What they run uses this GPU’s memory, so it can slow down other work here.')),
      on && (w?.code ? question(w.code, `${w.name || 'A computer'} wants to use this GPU.`, true) : h('div.card', {}, cap('Add a computer'),
        v.notice && h('p.text', { role: 'status' }, v.notice),
        w ? [h('div.row', {}, h('span.dot.pulse'), h('span.grow', {}, 'Waiting for the other computer', h('span.soft.num', { id: 'pool-left' })), h('button', { onclick: () => call('share_pairing', { open: false }) }, 'Close')),
          h('p.small.soft', {}, 'On a Mac: Pools → Find workers. On Windows or Linux: Pools → Use another computer’s GPU → Find computers.')]
          : [h('p.small.soft', {}, 'For five minutes, computers on this network can find this one and ask to pair.'), h('div', {}, h('button', { disabled: !!busy, onclick: () => doing('window', () => call('share_pairing', { open: true })) }, 'Pair a computer'))])),
      h('div.card', {}, cap('Paired computers'),
        v.paired.length ? v.paired.map(p => h('div.row', {}, h('span.dot', { class: v.connected.includes(p.id) ? 'on' : '' }), h('div.grow', {}, h('b', {}, p.name), h('div.tiny.soft', {}, [v.connected.includes(p.id) ? 'Connected' : null, p.address, 'paired ' + day(p.when)].filter(Boolean).join(' · '))),
          h('button.plain.danger', { onclick: async () => { if (await ask(`Forget ${p.name}?`, 'It is disconnected now and can’t use this GPU until you pair it again.', 'Forget')) call('pool_forget', { sharing: true, id: p.id }); } }, 'Forget')))
          : h('p.soft', {}, 'None yet.'),
        setup.access.earlier.length > 0 && h('p.small.soft', {}, `Paired with the earlier GPU app: ${setup.access.earlier.join(', ')}. Those still connect through Windows’ own SSH server while this GPU is shared. Close the earlier app first.`)),
    ]);
    const n = document.getElementById('pool-left');
    if (n && w) n.textContent = ` · ${Math.floor(w.seconds_left / 60)}:${String(w.seconds_left % 60).padStart(2, '0')} left`;
    fill(right, ['share', card], () => [h('div.card', {}, cap('This GPU now'), card ? gauges(card) : h('p.soft', {}, 'Readings need an NVIDIA GPU.')), about()]);
  }
  async function stopSharing(v) {
    if (v.connected.length && !await ask('Stop sharing?', 'Another computer is using this GPU. Its model stops.', 'Stop sharing')) return;
    call('share_stop');
  }

  function drawLead(s) {
    const v = s.pool.lead, on = v.phase === 'running', starting = v.phase === 'starting', get = getting(s), workers = setup?.workers ?? [];
    const w = workers.find(x => x.id === pick.worker) ?? workers[0], m = models.find(x => x.path === pick.model) ?? models[0], checked = v.phase === 'stopped' && v.devices.length > 0 && v.worker === w?.id;
    fill(left, ['lead', v.phase, v.note, v.error, v.devices, v.buffers, v.code, get, setup, lan(), pick, models, near, busy, on && s.server.port], () => trouble() ?? [
      v.code && question(v.code, 'Does the other computer show this code?', false),
      w && h('div.card', {}, h('div.row', {}, h('span.dot', { class: on ? 'on' : starting ? 'pulse' : v.phase === 'failed' ? 'bad' : '' }), h('h2.grow.cut', {}, on ? 'Running on both GPUs' : starting ? 'Starting…' : 'Run a model on both GPUs'),
        on || starting ? h('button', { onclick: () => call('pool_stop') }, on ? 'Stop' : 'Cancel') : [
          h('button', { disabled: !!busy, onclick: () => doing('check', () => start(w, null)) }, 'Check'), h('button.primary', { disabled: !!busy || !m, onclick: () => doing('start', () => start(w, m)) }, 'Start')]),
        v.error && h('p.warn.text', {}, v.error),
        starting && h('p.soft', {}, get ?? v.note),
        !on && !starting && h('div.fields', {},
          field('With', h('select', { onchange: e => { pick.worker = e.target.value; keep(); again(); } }, workers.map(x => h('option', { value: x.id, selected: x === w }, `${x.name} · ${x.gpu}`)))),
          field('Model', models.length ? h('select', { onchange: e => { pick.model = e.target.value; keep(); again(); } }, models.map(x => h('option', { value: x.path, selected: x === m }, `${x.name} · ${bytes(x.size)}`))) : h('button.link', { onclick: () => go('Discover') }, 'Download a model…')),
          gpuField(pick.lead, x => pick.lead = x),
          field('Context (tokens)', h('input', { type: 'number', min: 512, max: 1048576, step: 1024, value: pick.context || '', placeholder: 'auto', onchange: e => { const n = Number(e.target.value); pick.context = n >= 512 && n <= 1048576 ? n : 0; e.target.value = pick.context || ''; keep(); } }))),
        checked && h('p.good', {}, 'Both answered: ' + v.devices.map(d => `${d.name}, ${bytes(d.free_mib * 1048576)} free`).join(' · ')),
        on && [h('p.soft.text', {}, `${s.server.model} · OpenAI API on 127.0.0.1:${s.server.port}. Chat and Agents use it like any other model.`), split(v), h('div', {}, h('button', { onclick: () => go('Chat') }, 'Chat with it'))]),
      h('div.card', {}, cap('Computers you can use'),
        workers.map(x => h('div.row', {}, h('div.grow', {}, h('b', {}, x.name), h('div.tiny.soft', {}, [x.gpu, x.peer, 'paired ' + day(x.when)].join(' · '))),
          h('button.plain.danger', { onclick: async () => { if (await ask(`Forget ${x.name}?`, 'To use its GPU again, pair with it again.', 'Forget')) { await call('pool_forget', { sharing: false, id: x.id }); load(); } } }, 'Forget'))),
        near?.map(x => h('div.row', {}, h('span.dot.on'), h('div.grow', {}, h('b', {}, x.name), h('div.tiny.soft', {}, `${x.gpu} · ${x.address}`)), h('button', { disabled: !!busy, onclick: () => doing('pair', () => pair(x)) }, 'Pair'))),
        near?.length === 0 && h('p.warn.small', {}, 'None found. On the other computer, start sharing and open pairing. Its firewall can also block this.'),
        h('div.row', {}, h('button', { disabled: !!busy, onclick: () => doing('find', async () => { if (await allowed()) near = await call('pool_find', { network: lan().address }) ?? null; }) }, busy === 'find' ? 'Looking…' : 'Find computers')),
        !workers.length && near === null && h('p.small.soft', {}, 'On the other computer, open Dyno, share its GPU and choose Pair a computer. Then find it here.'), firewall()),
    ]);
    const far = v.readings?.gpus.find(g => g.selected) ?? v.readings?.gpus[0];
    fill(right, ['lead', far, on, s.machine.gpus], () => [
      on && h('div.card', {}, cap('Other GPU now'), far ? gauges({ use_percent: far.utilization_percent, memory_used: far.memory_used_bytes, memory_total: far.memory_total_bytes, celsius: far.temperature_c, watts: far.power_watts }) : h('p.soft', {}, 'The other computer sends no readings.')),
      s.machine.gpus.length > 0 && h('div.card', {}, cap('This GPU now'), gauges(s.machine.gpus[0])), about()]);
  }
  async function pair(x) {
    const r = await call('pool_pair', { network: lan().address, to: x });
    if (r === undefined) return;
    near = null; toast(`Paired with ${x.name}`); await load();
  }
  const start = (w, m) => call('pool_start', { worker: w.id, gpu: pick.lead, path: m?.path ?? null, options: { ...saved('launch', {}), context: pick.context } });
  const split = v => {
    const all = Object.entries(v.buffers), total = all.reduce((a, [, n]) => a + n, 0), name = d => v.devices.find(x => x.id === d)?.name ?? 'This computer’s memory';
    return total > 0 && h('div.col.gap4', {}, all.map(([d, n]) => h('div.part', {}, h('span.cut', {}, name(d)), h('div.bar', {}, bar(n / total)), h('span.small.soft.num', {}, bytes(n * 1048576)))));
  };
  const bar = f => { const i = h('i'); i.style.width = `${Math.min(100, Math.max(0, f * 100))}%`; return i; };
  const gauge = (label, value, f) => h('div.col.gap4', {}, h('div.row.small', {}, h('span.soft.grow', {}, label), h('b.num', {}, value)), f != null && h('div.bar', {}, bar(f)));
  const gauges = g => [g.use_percent != null && gauge('In use', g.use_percent + '%', g.use_percent / 100), g.memory_used != null && gauge('Memory', `${bytes(g.memory_used)} of ${bytes(g.memory_total)}`, g.memory_used / g.memory_total),
    g.celsius != null && gauge('Temperature', `${Math.round(g.celsius)} °C`), g.watts != null && gauge('Power', `${Math.round(g.watts)} W`)];
  const about = () => h('div.card', {}, cap('How it works'), h('p.small.soft', {}, 'The model’s layers are split between two GPUs, so it can be bigger than either could hold. It isn’t faster: every token crosses the network.'),
    h('p.small.soft', {}, 'Everything between the computers is encrypted. A paired computer reaches the GPU service and its readings, not your files.'));

  function tick(s) { if (!s) return; drawHead(); (pick.side === 'share' ? drawShare : drawLead)(s); }
  return { el, tick, show: load };
}
