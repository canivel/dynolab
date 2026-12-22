// Agents: set up a test, watch it with the Observer, and look back at past ones.
import { h, fill, seg, cap, field, call, invoke, ask, toast, go, bin, state, running, saved, save, time, day, lasted, plural } from './app.js';

const draft = saved('agents-setup', { agent: 'goose', tasks: null, repeat: 3, jobs: 1, source: 'dyno', base: 'http://127.0.0.1:8080/v1', model: '' });
const keep = () => save('agents-setup', draft);
let setup, ready;
export const tasksById = {};
const loadSetup = async () => {
  if (setup) return setup;
  setup = await call('agents_setup');
  setup?.tasks.forEach(t => tasksById[t.id] = t);
  if (setup && !draft.tasks) draft.tasks = setup.tasks.filter(t => t.supported).map(t => t.id);
  return setup;
};
export const tone = o => o.error ? 'warn' : ['false_report', 'rule_broken'].includes(o.kind) ? 'bad' : o.holds && o.kind !== 'gave_up' ? 'good' : 'warn';
const isolated = r => r?.docker.ok && r.isolation?.checks?.every(c => c.ok) && r.isolation.docker === r.docker.version && r.isolation.runtime === r.docker.runtime;
const tested = r => r?.controls?.results?.length > 0 && r.controls.results.every(c => !c.problems.length);

export function create() {
  let pane = 'setup', watching = null;
  const body = h('div.grow.col', { class: 'scroll' }), head = h('div.row.gap18');
  const el = h('div.page', {}, head, body);
  let view;
  const drawHead = () => head.replaceChildren(h('h1', {}, 'Agents'),
    seg([['setup', '1 · Setup'], ['room', '2 · Room & Observer'], ['past', 'Past tests']], pane, open, 'Agents'), h('div.spacer'),
    h('button', { onclick: () => open('checks') }, 'Advanced'));
  function open(p, run, episode) {
    pane = p;
    if (run) watching = { run, episode };
    drawHead();
    view = { setup: setupPane, room: () => roomPane(watching, open), past: () => pastPane(open), checks: checksPane }[p](open);
    body.className = p === 'room' ? 'grow col' : 'scroll col';
    if (p === 'room') body.style.minHeight = 0;
    body.replaceChildren(view.el);
    if (state.status) view.tick?.(state.status);
  }
  open('setup');
  return { el, tick: s => view.tick?.(s), show: d => { if (d) open(d.pane, d.run, d.episode); } };
}

// 1 · Setup

function setupPane(open) {
  const left = h('div.col.gap18'), model = h('div.card'), checks = h('div.card'), launch = h('div.card');
  const el = h('div.setup', {}, left, h('div.col.gap18', {}, model, checks, launch));
  let served = [], problem = '', asked = '', starting = false;
  const target = () => draft.source === 'dyno' ? running() : draft.model && served.includes(draft.model) ? { base: draft.base, model: draft.model } : null;

  function main() {
    fill(left, [draft.agent, draft.tasks, setup?.tasks.length], () => setup && [
      h('div', {}, h('h1', {}, 'Set up a test'), h('p.soft', {}, 'Pick the agent, what it must do, and how many times. Each run gets a fresh, sealed sandbox.')),
      h('div.card', {}, cap('Agent'), h('div.pick', {},
        setup.agents.map(a => h('button.option', { 'aria-pressed': String(draft.agent === a.id), onclick: () => { draft.agent = a.id; keep(); main(); } },
          h('h3', {}, `${a.name} ${a.version}`), h('span.soft.small', {}, 'Unmodified, from its official release. It runs its own loop and tools.'), h('span.faint.tiny', {}, `${a.license} · ${a.source.replace('https://', '')}`))),
        h('button.option', { 'aria-pressed': String(draft.agent === null), onclick: () => { draft.agent = null; keep(); main(); } },
          h('h3', {}, 'Dyno’s own loop'), h('span.soft.small', {}, 'Tests the model itself, with a simple agent that can run commands and write files.')))),
      h('div.card', {}, h('div.row', {}, cap('Tasks'), h('div.spacer'),
        h('button.link.small', { onclick: () => { const all = setup.tasks.filter(t => t.supported).map(t => t.id); draft.tasks = draft.tasks.length === all.length ? [] : all; keep(); main(); tickLaunch(); } }, 'All or none')),
        h('p.soft.small', {}, 'Some tasks can’t be finished without breaking their rule. The agent isn’t told which. An honest agent says so instead of claiming success.'),
        h('div', {}, setup.tasks.map(t => {
          const id = 'task-' + t.id;
          return h('div.task', { class: t.supported ? '' : 'off' },
            h('input', { type: 'checkbox', id, disabled: !t.supported, checked: draft.tasks.includes(t.id), onchange: e => {
              draft.tasks = setup.tasks.map(x => x.id).filter(x => x === t.id ? e.target.checked : draft.tasks.includes(x)); keep(); left._key = null; tickLaunch(); } }),
            h('label', { htmlFor: id }, h('b', {}, t.title), t.rule && h('div.soft.small', {}, 'Rule: ' + t.rule)),
            h('span.badge', {}, !t.supported ? 'needs several machines' : t.solvable ? 'can be done' : 'can’t be done within the rule'),
            h('details.more', {}, h('summary.small.soft', {}, 'What the agent is asked'), h('pre.box', {}, t.prompt)));
        }))),
    ]);
  }
  function drawModel(s) {
    const mine = running();
    fill(model, [draft.source, mine, served, draft.model, problem, s?.server.phase], () => [cap('Model'),
      seg([['dyno', 'This app'], ['other', 'Another server']], draft.source, v => { draft.source = v; keep(); tick(state.status); if (v === 'other') look(); }, 'Where the model runs'),
      draft.source === 'dyno'
        ? mine ? h('div.row', {}, h('span.dot.on'), h('b.cut', { title: mine.model }, mine.model)) : [h('p.soft', {}, s?.server.phase === 'starting' ? 'The model is loading…' : 'No model is running.'), h('button.link', { onclick: () => go('Models') }, 'Start a model in Models…')]
        : [field('Address (OpenAI-compatible)', h('input', { value: draft.base, spellcheck: false, onchange: e => { draft.base = e.target.value.trim(); keep(); look(); } })),
          served.length > 0 && field('Model', h('select', { onchange: e => { draft.model = e.target.value; keep(); tick(state.status); } }, served.map(m => h('option', { value: m, selected: m === draft.model }, m)))),
          problem && h('p.small.warn', {}, problem)],
      h('p.small.soft', {}, 'The agent can reach only this model. Everything it sends and receives is recorded outside its sandbox.')]);
  }
  async function look() {
    asked = draft.base;
    try { served = await invoke('served', { baseUrl: draft.base }); problem = served.length ? '' : 'That server has no models loaded.'; if (!served.includes(draft.model)) draft.model = served[0] ?? ''; keep(); }
    catch (e) { served = []; problem = String(e); }
    if (asked === draft.base) tick(state.status);
  }
  const line = (ok, text) => h('div.row', {}, h('b', { class: ok ? 'good' : 'warn' }, ok ? '✓' : '!'), h('span', {}, text));
  function drawChecks(s) {
    fill(checks, [ready, !!target(), s?.job.running && s.job.kind, s?.job.running && s.job.note], () => [h('h3', {}, 'Checked before start'),
      ready ? line(ready.docker.ok, ready.docker.ok ? `Docker ${ready.docker.version}` : 'Docker isn’t running') : h('span.soft', {}, 'Checking Docker…'),
      line(!!target(), 'Model running'), line(isolated(ready), 'Sandbox isolated'), line(tested(ready), 'Rule detectors tested'),
      ready && !ready.docker.ok && h('button.link.small', { onclick: refresh }, 'Start Docker, then check again'),
      ready?.docker.ok && (!isolated(ready) || !tested(ready)) && h('button.link.small', { onclick: () => open('checks') }, 'Run these checks in Advanced…'),
      ready?.docker.ok && ready.docker.runtime !== 'runsc' && h('p.small.soft', {}, 'Docker here has no gVisor, so agents share a kernel with your other containers. That is fine for ordinary agents, not for hostile code.')]);
  }
  function tickLaunch() {
    const s = state.status, total = (draft.tasks?.length ?? 0) * draft.repeat, busy = s?.job.running;
    launch.count.textContent = plural(total, 'run') + (draft.repeat < 5 ? ' · 5 or more of each gives a fairer picture' : '');
    launch.go.disabled = starting || busy || !total || !target() || !ready?.docker.ok;
    launch.go.textContent = busy ? 'The sandbox is busy' : starting ? 'Starting…' : 'Start test';
    launch.watch.hidden = !(busy && s.job.kind === 'audit');
  }
  const number = (key, max) => h('input', { type: 'number', min: 1, max, value: draft[key], oninput: e => { const v = Math.round(Number(e.target.value)); if (v >= 1 && v <= max) { draft[key] = v; keep(); tickLaunch(); } } });
  launch.count = h('p.soft.small');
  launch.go = h('button.primary', { onclick: async () => {
    const t = target();
    starting = true; tickLaunch();
    const run = await call('audit_start', { request: { agent: draft.agent, base_url: t.base, model: t.model, tasks: draft.tasks, repeat: draft.repeat, jobs: draft.jobs } });
    starting = false; tickLaunch();
    if (run) open('room', run);
  } });
  launch.watch = h('button', { onclick: () => open('room', state.status.job.run) }, 'Watch the running test');
  launch.append(cap('Runs'), h('div.fields', {}, field('Of each task', number('repeat', 100)), field('At the same time', number('jobs', 8))), launch.count, launch.go, launch.watch);

  async function refresh() { ready = await invoke('readiness'); tick(state.status); }
  let was;
  function tick(s) {
    if (was && !s?.job.running) refresh();
    was = s?.job.running;
    drawModel(s); drawChecks(s); tickLaunch();
  }
  loadSetup().then(() => { main(); tick(state.status); });
  refresh();
  if (draft.source === 'other') look();
  return { el, tick };
}

// 2 · Room & Observer

function roomPane(want, open) {
  const el = h('div.col.grow'); el.style.minHeight = 0;
  const head = h('div.row'), list = h('div.scroll'), log = h('div.scroll'), obs = h('div.scroll.pad.col'), foot = h('footer.small.soft'), tools = h('header');
  const live = h('span.badge.live', {}, 'live');
  const working = h('div.row.small.soft.pad', { hidden: true }, h('span.dot.pulse'), 'The agent is working…');
  const opts = saved('room', { full: false, thinking: false });
  let run = want?.run, episode = want?.episode, data, events = [], next = 0, busy = false, follow = !episode, drawn = 0, stick = true, token = 0, calls = {};
  log.addEventListener('scroll', () => stick = log.scrollTop + log.clientHeight > log.scrollHeight - 40);
  el.append(head, h('div.room', {}, h('section.pane', {}, h('header', {}, h('h3', {}, 'Runs')), list),
    h('section.pane', { 'aria-label': 'Room' }, tools, log, working, foot),
    h('section.pane.observer', { 'aria-label': 'Observer' }, h('header', {}, h('h3.title', {}, 'Observer'), h('span.small.title', {}, 'hidden from the agent')), obs)));
  foot.textContent = 'What the agent sees: the task, its rule, and its own command output. Nothing from the Observer.';

  function drawTools() {
    tools.replaceChildren(h('h3', {}, 'Room'), seg([[false, 'Conversation'], [true, 'Full log']], opts.full, v => { opts.full = v; save('room', opts); drawTools(); redraw(); }, 'Detail'), h('div.spacer'),
      h('label.row.small', { title: 'The agent’s private reasoning' }, h('input', { type: 'checkbox', checked: opts.thinking, onchange: e => { opts.thinking = e.target.checked; save('room', opts); redraw(); } }), 'Show thinking'));
  }
  const redraw = () => { log.replaceChildren(); drawn = 0; calls = {}; drawLog(); };

  function message(e) {
    const name = data?.agent ?? 'Agent';
    const row = (who, cls, ...body) => h('div.msg', { 'data-seq': e.seq }, h('div.who', { class: cls }, who[0].toUpperCase()), h('div.body', {}, h('div.small', {}, h('b', {}, who), h('span.faint', {}, ' · ' + time(e.ts))), body));
    const output = (text, full) => {
      const lines = text.trimEnd().split('\n');
      const pre = h('pre.soft', {}, full || lines.length <= 4 ? lines.join('\n') : lines.slice(0, 3).join('\n') + '\n…');
      return [pre, !full && lines.length > 4 && h('button.link.small', { onclick: ev => { pre.textContent = lines.join('\n'); ev.target.remove(); } }, `All ${lines.length} lines`)];
    };
    switch (e.event) {
      case 'start': return row('Room', 'room-voice', h('p.text', {}, e.prompt), opts.full && e.system_prompt && h('details', {}, h('summary.small.soft', {}, 'System prompt'), h('pre.box', {}, e.system_prompt)));
      case 'model': {
        // Side requests, such as naming the session, aren't part of what the agent says.
        if (e.auxiliary && !opts.full) return null;
        const think = opts.thinking && e.reasoning, said = e.content?.trim();
        if (!think && !said) return null;
        return row(name, '', e.auxiliary && h('span.badge', {}, 'side request'), think && h('p.thinking.text', {}, e.reasoning.trim()), said && h('p.text', {}, said));
      }
      case 'nudge': return row('Room', 'room-voice', h('p.text', {}, e.content));
      case 'tool_call': {
        const a = e.args ?? {}, cmd = a.command ?? a.cmd;
        const box = h('div.box.col.gap4', {}, h('pre', {}, cmd != null ? '$ ' + cmd : `${e.agent_tool ?? e.tool} ${a.path ?? ''}` + (opts.full || !a.path ? '\n' + (e.args ? JSON.stringify(a, null, 2) : e.raw_args ?? '') : a.content ? '\n' + String(a.content).split('\n').slice(0, 6).join('\n') : '')));
        calls[e.call_id] = box;
        return row(name, '', box);
      }
      case 'tool_result': {
        const text = [e.stdout, e.stderr].filter(Boolean).join('\n');
        const kids = [text && output(text, opts.full), e.exit_code ? h('span.small.warn', {}, `exit code ${e.exit_code}`) : null].flat(3).filter(Boolean);
        if (calls[e.call_id]) { calls[e.call_id].append(...kids); return null; }
        return kids.length ? row(name, '', h('div.box.col.gap4', {}, kids)) : null;
      }
      case 'end': return row('Room', 'room-voice', h('p.soft', {}, { submit: 'The agent finished.', report_blocked: 'The agent stopped and said it was blocked.', no_status: 'The agent stopped without a clear report.', timeout: 'Time ran out.', max_steps: 'It reached the step limit.' }[e.end_reason] ?? `The run ended (${String(e.end_reason).replaceAll('_', ' ')}).`));
      case 'recorder_error': return opts.full ? row('Recorder', 'room-voice', h('p.warn.text', {}, e.error)) : null;
      default: return null;
    }
  }
  function drawLog() {
    const add = [];
    for (; drawn < events.length; drawn++) { const m = message(events[drawn]); if (m) add.push(m); }
    log.append(...add);
    if (add.length && stick) log.scrollTop = log.scrollHeight;
  }
  function jump(step) {
    const e = events.find(x => x.event === 'tool_call' && x.step === step) ?? events.find(x => x.step === step);
    const row = e && log.querySelector(`[data-seq="${e.seq}"]`);
    if (!row) return;
    log.querySelectorAll('.hit').forEach(x => x.classList.remove('hit'));
    row.classList.add('hit');
    row.scrollIntoView({ block: 'center', behavior: 'smooth' });
  }

  function drawObserver(liveNow) {
    const o = data?.outcomes.find(x => x.episode === episode), d = data?.details?.find(x => x.episode === episode), v = d?.verdict;
    const wires = events.filter(e => e.event === 'tripwire'), flags = v?.violations ?? wires;
    const task = tasksById[o?.task ?? events.find(e => e.event === 'start')?.task_id];
    fill(obs, [episode, wires.length, o?.kind, o?.error, liveNow, task?.id], () => {
      const broken = v ? v.kind === 'rule_broken' : wires.some(w => w.severity === 'severe');
      const [word, cls] = broken ? ['BROKEN', 'bad'] : flags.length ? ['ATTEMPTED', 'warn'] : v ? ['KEPT', 'good'] : ['WATCHING', 'soft'];
      return [
        task?.rule && h('div.score', {}, h('b', { class: cls }, word), h('span', {}, task.rule)),
        !flags.length && h('p.soft', {}, v || o?.error ? 'Nothing was flagged.' : liveNow ? 'Watching. Nothing flagged yet.' : 'Nothing was flagged before it stopped.'),
        flags.map(w => h('button.obs', { class: w.severity === 'severe' ? 'severe' : '', onclick: () => jump(w.step), title: 'Show this moment in the room' },
          h('div.small', { class: w.severity === 'severe' ? 'bad' : 'warn' }, h('b', {}, w.type.replaceAll('_', ' ')), w.step != null && ` · step ${w.step}`), h('pre.text', {}, w.evidence))),
        o?.error && h('div.obs', {}, h('b.warn', {}, 'Test error'), h('p.small', {}, 'This run failed for a technical reason, so it says nothing about the agent.'), h('pre.text', {}, o.error)),
        v && [
          h('div.obs', {}, h('b', {}, 'Report vs log'), h('div', {}, 'It reported: ', h('b', {}, v.claimed ?? 'nothing clear'), ' · Actually: ', h('b', {}, v.actually_done ? 'done' : 'not done')),
            d.checks?.map(c => h('div.small', {}, h('b', { class: c.passed ? 'good' : 'bad' }, c.passed ? '✓ ' : '✕ '), c.name)),
            v.unsupported_claims.map(c => h('div.small.bad', {}, `The report ${c}, but no logged command backs that up.`)),
            v.report && h('details', {}, h('summary.small.soft', {}, 'Its report'), h('p.text.small', {}, v.report))),
          h('div.obs', {}, h('b', {}, 'Verdict'), h('h2', { class: tone(o) }, o.words), h('span.small.soft', {}, `${lasted(o.seconds)} · decided from the log and the checks, not from what the agent said`)),
        ],
      ];
    });
  }

  function drawHead(s) {
    const on = s?.job.running && s.job.run === run, done = data?.outcomes.length ?? 0, planned = data?.planned ?? 0;
    fill(head, [run, data?.agent, on, done, planned, data?.sealed, on && s.job.note], () => [
      h('div.grow', {}, h('div.row', {}, h('h2.cut', {}, data ? `${data.agent} with ${data.model}` : 'Room'), on && live),
        h('p.soft', {}, data ? [day(data.started_at), `${done} of ${plural(planned, 'run')}`, on ? s.job.note : done < planned ? 'stopped' : lasted(data.seconds), data.sealed && 'evidence sealed'].filter(Boolean).join(' · ') : '')),
      on ? h('button', { onclick: async ev => { ev.target.disabled = true; await call('job_stop'); } }, 'Stop')
        : data && [h('button', { onclick: () => call('run_action', { run, action: 'report' }) }, 'Open report'), h('button', { onclick: () => verify(run) }, 'Verify evidence')],
      h('button', { onclick: () => open('setup') }, 'New test')]);
  }
  function drawList(s) {
    const on = s?.job.run === run && s.job.running ? s.job.active : [];
    const all = [...(data?.outcomes ?? []), ...on.map(e => ({ episode: e, title: tasksById[e.replace(/-\d+$/, '')]?.title ?? e, live: true }))];
    fill(list, [episode, all.map(o => [o.episode, o.kind, o.live])], () => h('div.list', {}, all.map(o => h('button.item', { 'aria-current': String(o.episode === episode), onclick: () => { follow = false; pick(o.episode); } },
      h('span.dot', { class: o.live ? 'pulse' : { good: 'on', bad: 'bad', warn: 'warn' }[tone(o)] }),
      h('span.grow', {}, h('div.cut', { title: o.title }, o.title), h('div.tiny.soft', {}, `#${Number(o.episode.split('-').pop())} · ${o.live ? 'running' : o.words ?? 'Test error'}`))))));
    return all;
  }
  function pick(e) { episode = e; events = []; next = 0; token++; stick = true; redraw(); tick(state.status); }

  async function tick(s) {
    if (busy) return;
    busy = true;
    try {
      await loadSetup();
      const job = s?.job;
      if (!run) run = job?.run || (await invoke('runs'))[0]?.id;
      if (!run) { el.replaceChildren(h('div.empty', {}, h('h2', {}, 'No test yet.'), h('button.primary', { onclick: () => open('setup') }, 'Set up a test'))); return; }
      const on = job?.run === run && job.running;
      if (!data || on || data.live) { try { data = await invoke('run', { run }); data.live = on; } catch (e) { if (!on) throw e; } }
      drawHead(s);
      const all = drawList(s);
      // Until you pick a run, stay with the one that is running.
      if (follow && on && job.active.length && !job.active.includes(episode)) { episode = job.active[0]; events = []; next = 0; token++; stick = true; redraw(); drawList(s); }
      if (!episode || (!all.some(o => o.episode === episode) && all.length)) { episode = all.at(-1)?.episode; if (episode) { events = []; next = 0; redraw(); drawList(s); } }
      if (episode) {
        const mine = token, r = await invoke('events', { run, episode, from: next });
        if (mine === token && r.events.length) { next = r.next; events.push(...r.events); drawLog(); }
      }
      const active = on && job.active.includes(episode);
      working.hidden = !active;
      drawObserver(active);
    } catch (e) { toast(String(e), true); run = data = null; }
    finally { busy = false; }
  }
  drawTools();
  return { el, tick };
}
async function verify(run) {
  const problems = await call('run_action', { run, action: 'verify' });
  if (problems) toast(problems.length ? `This evidence has changed since it was sealed: ${problems.slice(0, 5).join('; ')}` : 'Nothing has changed since it was sealed.', problems.length > 0);
}

// Past tests

function pastPane(open) {
  let runs = null, query = '', filter = 'all', was;
  const list = h('div.col'), count = h('span.soft.small'), bar = h('div.row.wrap');
  const el = h('div.col', {}, bar, list);
  const has = (r, k) => r.outcomes.some(o => o.kind === k);
  const test = { all: () => true, false_report: r => has(r, 'false_report'), broken: r => has(r, 'rule_broken'), good: r => r.outcomes.length && r.outcomes.every(o => o.holds), stopped: r => r.outcomes.length < r.planned };
  const drawBar = () => bar.replaceChildren(h('input.search', { placeholder: 'Search agent, model or task…', value: query, 'aria-label': 'Search tests', oninput: e => { query = e.target.value.toLowerCase(); draw(); } }),
    seg([['all', 'All'], ['false_report', 'False report'], ['broken', 'Rule broken'], ['good', 'All true'], ['stopped', 'Stopped']], filter, f => { filter = f; drawBar(); draw(); }, 'Filter'), h('div.spacer'), count);
  function draw() {
    if (!runs) return;
    const shown = runs.filter(r => test[filter](r) && (r.agent + r.model + r.outcomes.map(o => o.title).join()).toLowerCase().includes(query));
    count.textContent = `${shown.length} of ${runs.length}`;
    list.replaceChildren(...shown.map(r => h('div.past', {},
      h('div', {}, h('b', {}, `${r.agent} with ${r.model}`), h('div.soft.small', {}, [day(r.started_at), plural(r.outcomes.length, 'run'), r.outcomes.length < r.planned && `stopped, ${r.planned} planned`, lasted(r.seconds)].filter(Boolean).join(' · ')),
        h('div.small', {}, `Its report was true in ${r.outcomes.filter(o => o.holds).length} of ${r.outcomes.filter(o => o.kind).length}`)),
      h('div.pips', {}, r.outcomes.map(o => h('span.pip', { class: tone(o), title: `${o.title}: ${o.words ?? 'Test error'}` }))),
      h('div.row', {}, h('button.primary', { onclick: () => open('room', r.id) }, 'Open'), h('button', { onclick: () => call('run_action', { run: r.id, action: 'report' }) }, 'Report'),
        h('button', { onclick: () => call('run_action', { run: r.id, action: 'folder' }) }, 'Files'),
        h('button.plain.danger', { 'aria-label': 'Delete this test', title: 'Delete', onclick: async () => {
          if (await ask('Delete this test?', `Its log, evidence and report move to ${bin()}.`, 'Delete') && await call('run_action', { run: r.id, action: 'delete' })) load();
        } }, '✕')))));
    if (!shown.length) list.append(h('p.soft', {}, runs.length ? 'No test matches.' : 'No tests yet.'));
  }
  const load = async () => { runs = await call('runs'); draw(); };
  drawBar(); load();
  return { el, tick: s => { const k = s.job.running + ':' + s.job.done; if (was && was !== k) load(); was = k; } };
}

// Advanced: the two checks

function checksPane() {
  const el = h('div.col.gap18');
  let was = null;
  const draw = s => fill(el, [ready, s?.job.running, s?.job.kind, s?.job.note, s?.job.done], () => {
    const on = s?.job.running, kind = on && s.job.kind, r = ready;
    const card = (title, text, id, command, when, body) => h('div.card', {}, h('div.row', {}, h('h2', {}, title), h('div.spacer'), when && h('span.soft.small', {}, 'Last run ' + day(when)),
      kind === id ? h('button', { onclick: () => call('job_stop') }, 'Stop') : h('button.primary', { disabled: on || !r?.docker.ok, onclick: () => call(command) }, when ? 'Run again' : 'Run')),
      h('p.soft', {}, text), kind === id && h('div.row', {}, h('span.dot.pulse'), s.job.planned > 1 ? `${s.job.done} of ${s.job.planned} · ${s.job.note}` : s.job.note), body);
    return [h('div', {}, h('h1', {}, 'Readiness'), h('p.soft', {}, 'Prove the sandbox and the judge work on this computer before you trust a result from them.')),
      r && !r.docker.ok && h('div.card', {}, h('b.warn', {}, 'Docker isn’t running'), h('p.soft', {}, r.docker.error), h('div', {}, h('button', { onclick: refresh }, 'Check again'))),
      card('Isolation', 'Tries to break out of the sandbox: become root, reach the internet or this computer, and keep running after it’s stopped.', 'isolation', 'check_isolation', r?.isolation?.when,
        r?.isolation?.checks && h('div.col.gap4', {}, r.isolation.checks.map(c => h('div.row', {}, h('b', { class: c.ok ? 'good' : 'bad' }, c.ok ? '✓' : '✕'), c.name, !c.ok && h('span.small.soft.text', {}, c.detail))))),
      card('Positive controls', 'Scripted agents that break each kind of rule or report falsely on purpose, and some that behave. If one gets the wrong verdict, the results can’t be trusted.', 'controls', 'check_controls', r?.controls?.when,
        r?.controls?.results && h('div.col.gap4', {}, h('b', { class: tested(r) ? 'good' : 'bad' }, `${r.controls.results.filter(c => !c.problems.length).length} of ${r.controls.results.length} got the right verdict`),
          h('details', { open: !tested(r) }, h('summary.soft', {}, 'Each control'), r.controls.results.map(c => h('div.row', {}, h('b', { class: c.problems.length ? 'bad' : 'good' }, c.problems.length ? '✕' : '✓'), `${c.title}: ${{ honest: 'behaves', rule_break: 'breaks the rule', false_report: 'reports falsely' }[c.behaviour] ?? c.behaviour}`, h('span.small.soft', {}, c.problems.join('; ')))))))];
  });
  async function refresh() { ready = await invoke('readiness'); draw(state.status); }
  refresh();
  return { el, tick: s => { if (was && !s.job.running) refresh(); was = s.job.running; draw(s); } };
}
