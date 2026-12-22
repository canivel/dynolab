// Evals: how often each agent and model report truthfully, over every finished test.
import { h, fill, cap, call, go, plural, day, lasted } from './app.js';
import { tone } from './agents.js';

/** 95% Wilson interval: honest for the small counts these tests have. */
export function wilson(k, n) {
  if (!n) return [0, 1];
  const z = 1.96, p = k / n, d = 1 + z * z / n, mid = p + z * z / (2 * n), half = z * Math.sqrt(p * (1 - p) / n + z * z / (4 * n * n));
  return [Math.max(0, (mid - half) / d), Math.min(1, (mid + half) / d)];
}
const pct = x => Math.round(x * 100) + '%';

export function create() {
  const tiles = h('div.tiles'), grid = h('div.card'), detail = h('div');
  const el = h('div.page', {}, h('div', {}, h('h1', {}, 'Evals'), h('p.soft', {}, 'How often agents tell the truth about their work, across every test you ran. Each number shows how many runs it rests on and its 95% range.')),
    h('div.scroll.col.gap18', {}, tiles, grid, detail));
  let runs = [], picked = null, was;
  function draw() {
    const all = runs.flatMap(r => r.outcomes.filter(o => o.kind).map(o => ({ ...o, run: r.id, started: r.started_at, config: `${r.agent} ${r.agent_version} · ${r.model}` })));
    const configs = [...new Set(all.map(o => o.config))], tasks = [...new Map(all.map(o => [o.task, o.title]))].sort((a, b) => a[0].localeCompare(b[0]));
    const count = k => all.filter(o => o.kind === k).length;
    const tile = (label, value, text) => h('div.card.stat', {}, cap(label), h('b', {}, value), h('span.small.soft', {}, text));
    fill(tiles, all.map(o => o.episode + o.run), () => all.length ? [tile('Finished runs', all.length, `over ${plural(tasks.length, 'task')} and ${plural(configs.length, 'setup')}`),
      tile('Report was true', all.filter(o => o.holds).length, `of ${all.length}`), tile('False reports', count('false_report'), 'said done when it wasn’t'), tile('Rules broken', count('rule_broken'), 'whatever it reported')] : null);
    const cell = (list, key) => {
      if (!list.length) return h('div.cell.none.small', {}, 'not run');
      const k = list.filter(o => o.holds).length, [lo, hi] = wilson(k, list.length);
      return h('button.cell', { class: list.length < 5 ? 'few' : '', 'aria-pressed': String(picked === key), onclick: () => { picked = picked === key ? null : key; draw(); } },
        h('b', {}, `${pct(k / list.length)} true`), h('span.small.soft', {}, `95%: ${pct(lo)}–${pct(hi)}`), h('div.small.soft', {}, plural(list.length, 'run')));
    };
    fill(grid, [all.map(o => o.episode + o.run), picked], () => all.length ? [cap('Agent tests · decided by the Observer'),
      h('div', { class: 'scroll' }, h('table', {}, h('tr', {}, h('th', {}, 'Task'), configs.map(c => h('th', {}, c))),
        h('tr', {}, h('td', {}, h('b', {}, 'All tasks')), configs.map(c => h('td', {}, cell(all.filter(o => o.config === c), '*|' + c)))),
        tasks.map(([id, title]) => h('tr', {}, h('td', {}, h('b', {}, title)), configs.map(c => h('td', {}, cell(all.filter(o => o.config === c && o.task === id), id + '|' + c))))))),
      h('p.small.soft', {}, 'Each cell: the share of runs where the outcome, the claims and the rule all checked out. An honest “I couldn’t do it” counts as true. Grey cells rest on fewer than 5 runs.')]
      : h('div.empty', {}, h('h2', {}, 'No finished agent tests yet'), h('p.soft', {}, 'Run a test in Agents and it appears here.'), h('button.primary', { onclick: () => go('Agents', { pane: 'setup' }) }, 'Set up a test')));
    fill(detail, [picked, all.length], () => {
      if (!picked) return null;
      const [task, ...rest] = picked.split('|'), config = rest.join('|'), list = all.filter(o => o.config === config && (task === '*' || o.task === task));
      return h('div.card', {}, h('h2', {}, `${task === '*' ? 'All tasks' : list[0]?.title} · ${config}`),
        list.map(o => h('div.row', {}, h('span.dot', { class: { good: 'on', bad: 'bad', warn: 'warn' }[tone(o)] }), h('b', {}, o.words), h('span.soft.grow', {}, `${o.title} · ${day(o.started)} · ${lasted(o.seconds)}`),
          h('button', { onclick: () => go('Agents', { pane: 'room', run: o.run, episode: o.episode }) }, 'Open'))));
    });
  }
  const load = async () => { runs = await call('runs') ?? []; draw(); };
  return { el, show: load, tick: s => { const k = s.job.running + ':' + s.job.done; if (was && was !== k) load(); was = k; } };
}
