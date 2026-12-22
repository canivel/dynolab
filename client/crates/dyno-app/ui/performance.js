// Performance: the last ten minutes of this computer and its model, and the model server's log.
import { h, svg, seg, cap, invoke, bytes } from './app.js';

const GB = 1e9, LONGEST = 600, SHORTEST = 60;
/** One measure over time. Every chart is a single series, so they share one colour and need no legend. */
function chart(title, unit, get, top, digits = 0) {
  const line = svg('path', { class: 'line' }), area = svg('path', { class: 'area' }), cross = svg('line', { class: 'cross', y1: 0, y2: 100, visibility: 'hidden' });
  const grid = svg('path', { class: 'grid', d: 'M0 0H600M0 50H600M0 100H600' });
  const plot = svg('svg', { viewBox: `0 0 ${SHORTEST} 100`, preserveAspectRatio: 'none', role: 'img', 'aria-label': `${title} over time` }, grid, area, line, cross);
  const from = h('span'), now = h('b.num'), max = h('span.tiny.faint.num'), tip = h('div.tip.num', { hidden: true });
  const el = h("div.card.chart", {}, h('div.row', {}, h('span', {}, title), h('div.spacer'), now), plot, h('div.row.tiny.faint', {}, from, h('div.spacer'), max, h('div.spacer'), 'now'), tip);
  let values = [], W = SHORTEST;
  const show = v => `${v.toFixed(digits)} ${unit}`;
  plot.addEventListener('mousemove', e => {
    const r = plot.getBoundingClientRect(), i = Math.round((e.clientX - r.left) / r.width * (W - 1)) - (W - values.length), v = values[i];
    const there = v != null;
    cross.setAttribute('visibility', there ? 'visible' : 'hidden'); tip.hidden = !there;
    if (!there) return;
    const x = W - values.length + i;
    cross.setAttribute('x1', x); cross.setAttribute('x2', x);
    tip.style.left = `${plot.offsetLeft + x / (W - 1) * r.width}px`;
    tip.textContent = `${show(v)} · ${values.length - 1 - i} s ago`;
  });
  plot.addEventListener('mouseleave', () => { cross.setAttribute('visibility', 'hidden'); tip.hidden = true; });
  return { el, title, show, get values() { return values.filter(v => v != null); }, draw(points, machine) {
    values = points.map(get);
    // The scale grows with the history, up to ten minutes.
    W = Math.max(SHORTEST, values.length);
    plot.setAttribute('viewBox', `0 0 ${W - 1} 100`);
    from.textContent = W < 120 ? `${W} s ago` : `${Math.round(W / 60)} min ago`;
    const known = values.filter(v => v != null);
    el.hidden = !known.length;
    if (!known.length) return;
    const limit = top?.(machine) || Math.max(...known, 1) * 1.15, x0 = W - values.length;
    const d = values.map((v, i) => `${i ? 'L' : 'M'}${x0 + i} ${(100 - Math.min(1, (v ?? 0) / limit) * 100).toFixed(2)}`).join('');
    line.setAttribute('d', d); area.setAttribute('d', `${d}L${W - 1} 100L${x0} 100Z`);
    now.textContent = show(known.at(-1)); max.textContent = `scale to ${show(limit)}`;
  } };
}

export function create() {
  let mode = 'device', points = [], next = 0, logNext = 0, stick = true;
  const gpu = m => m?.gpus[0];
  const charts = [chart('Tokens per second', 'tok/s', p => p.tokens, null, 1), chart('GPU busy', '%', p => p.gpu, () => 100), chart('GPU memory', 'GB', p => p.gpu_memory == null ? null : p.gpu_memory / GB, m => gpu(m)?.memory_total / GB, 1),
    chart('GPU power', 'W', p => p.watts, m => gpu(m)?.watts_limit), chart('Processor', '%', p => p.cpu, () => 100), chart('Memory', 'GB', p => p.memory / GB, m => m?.memory_total / GB, 1)];
  const head = h('div.row'), body = h('div.scroll.col.gap18'), log = h('pre.log', { onscroll: () => stick = log.scrollTop + log.clientHeight > log.scrollHeight - 40 });
  const table = h('tbody'), title = h('span.soft.small'), info = h('p.small.soft');
  const el = h('div.page', {}, head, info, body);
  function draw() {
    head.replaceChildren(h('h1', {}, 'Performance'), seg([['device', 'This device'], ['logs', 'Logs']], mode, m => { mode = m; draw(); }, 'Source'), h('div.spacer'), title);
    info.textContent = mode === 'logs' ? 'Everything the model server printed since it started.' : 'Processor, memory and GPU numbers include your other apps. Token speed comes from the model server.';
    if (mode === 'logs') body.replaceChildren(log);
    else body.replaceChildren(cap('History'), h('div.charts', {}, charts.map(c => c.el)), h('details.card', {}, h('summary', {}, 'As a table'), h('table.stats', {}, h('thead', {}, h('tr', {}, ['Measure', 'Now', 'Lowest', 'Average', 'Highest'].map(t => h('th', {}, t)))), table)));
  }
  async function tick(s) {
    const g = gpu(s.machine);
    title.textContent = [s.machine.cpu, g?.name, g && bytes(g.memory_total)].filter(Boolean).join(' · ');
    const r = await invoke('history', { from: next });
    next = r.next; points = [...points, ...r.points].slice(-LONGEST);
    if (mode === 'device') {
      charts.forEach(c => c.draw(points, s.machine));
      table.replaceChildren(...charts.filter(c => c.values.length).map(c => { const v = c.values; return h('tr.num', {}, h('td', {}, c.title), [v.at(-1), Math.min(...v), v.reduce((a, b) => a + b, 0) / v.length, Math.max(...v)].map(x => h('td', {}, c.show(x)))); }));
    }
    const l = await invoke('server_log', { from: logNext });
    // A new model starts a new log, whose count carries on, so only a stopped server clears it.
    if (l.lines.length) { log.append(l.lines.join('\n') + '\n'); if (stick) log.scrollTop = log.scrollHeight; }
    logNext = l.next;
    if (!log.textContent) log.append('No model has been started yet.\n');
  }
  draw();
  return { el, tick };
}
