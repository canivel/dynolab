// Chat with the running model. Conversations stay on this computer.
import { h, fill, cap, call, invoke, Channel, ask, go, bin, running, state } from './app.js';

/** Fenced code, inline code and bold. Everything else stays as the model wrote it. */
function rich(text) {
  return text.split(/(```[\s\S]*?(?:```|$))/).map(part => {
    if (part.startsWith('```')) return h('pre.box', {}, part.replace(/^```[^\n]*\n?/, '').replace(/\n?```$/, ''));
    return part.trim() && h('p.text', {}, part.trim().split(/(`[^`\n]+`|\*\*[^*\n]+\*\*)/).map(x => x.startsWith('`') && x.length > 2 ? h('code', {}, x.slice(1, -1)) : x.startsWith('**') && x.length > 4 ? h('b', {}, x.slice(2, -2)) : x));
  });
}

export function create() {
  let chats = [], chat = null, busy = null, stick = true;
  const list = h('div.scroll'), top = h('div.row.pad'), thread = h('div.thread'), scroll = h('div.scroll', { onscroll: () => stick = scroll.scrollTop + scroll.clientHeight > scroll.scrollHeight - 40 }, thread);
  const input = h('textarea', { rows: 1, placeholder: 'Ask it something.', 'aria-label': 'Message', oninput: grow, onkeydown: e => { if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) { e.preventDefault(); send(); } } });
  const button = h('button.primary', { onclick: () => busy ? invoke('chat_stop') : send() }, 'Send');
  const composer = h('div.composer', {}, input, button);
  const el = h('div.split', {}, h('aside.side', {}, h('header', {}, cap('Conversations'), h('div.spacer'), h('button.plain', { onclick: () => pick(null) }, '+ New')), list), h('div.col', {}, top, scroll, composer));
  el.lastChild.style.cssText = 'min-height:0;gap:0';
  function grow() { input.style.height = 'auto'; input.style.height = input.scrollHeight + 2 + 'px'; }
  const bottom = () => { if (stick) scroll.scrollTop = scroll.scrollHeight; };

  function bubble(m) {
    const you = m.role === 'user';
    const body = h('div.body', {}, h('div.small', {}, h('b', {}, you ? 'You' : m.model ?? 'Model'), m.speed && h('span.faint', {}, ` · ${m.speed.toFixed(1)} tok/s`)),
      m.thinking && h('details', { open: !m.content && m === busy }, h('summary.small.soft', {}, m.content ? 'Thinking' : 'Thinking…'), h('p.thinking.text.small', {}, m.thinking.trim())),
      you ? h('p.text', {}, m.content) : rich(m.content), m === busy && !m.content && !m.thinking && h('span.soft', {}, 'Reading…'), m.note && h('p.small.warn.text', {}, m.note));
    return h('div.msg', {}, h('div.who', { class: you ? 'you' : '' }, you ? 'Y' : 'M'), body);
  }
  function draw() {
    thread.replaceChildren(...(chat?.messages ?? []).map(bubble));
    if (!chat) thread.append(h('div.empty', {}, h('h2', {}, running() ? 'Ask it something.' : 'No model is running'), h('p.soft', {}, running() ? 'It runs on this computer. Nothing you write leaves it.' : 'Start one in Models, then come back.'),
      !running() && h('button.primary', { onclick: () => go('Models') }, 'Open Models')));
    bottom();
  }
  function drawList() {
    fill(list, [chats.map(c => [c.id, c.title]), chat?.id], () => h('div.list', {}, chats.map(c => h('div.row.gap4', {}, h('button.item', { 'aria-current': String(c.id === chat?.id), onclick: () => pick(c) }, h('span.cut', { title: c.title }, c.title)),
      h('button.plain', { 'aria-label': `Delete ${c.title}`, onclick: async () => { if (await ask('Delete this conversation?', `It moves to ${bin()}.`, 'Delete')) { await call('chat_delete', { id: c.id }); chats = chats.filter(x => x !== c); if (chat === c) pick(null); drawList(); } } }, '✕')))));
  }
  function pick(c) { if (busy) return; chat = c; stick = true; draw(); drawList(); input.focus(); }

  async function send() {
    const text = input.value.trim(), m = running();
    if (!text || busy || !m) return;
    if (!chat) { chat = { id: `chat-${Date.now()}`, title: text.slice(0, 60), messages: [] }; chats.unshift(chat); }
    chat.messages.push({ role: 'user', content: text });
    const sent = chat.messages.filter(x => x.content).map(({ role, content }) => ({ role, content }));
    const answer = busy = { role: 'assistant', content: '', thinking: '', model: m.model };
    chat.messages.push(answer);
    input.value = ''; grow(); stick = true; draw(); drawList(); tick(state.status);
    // Redraw at most once per frame, however fast tokens arrive.
    let queued = false;
    const show = () => { if (queued) return; queued = true; requestAnimationFrame(() => { queued = false; thread.lastChild?.replaceWith(bubble(answer)); bottom(); }); };
    const on = new Channel();
    on.onmessage = p => {
      if (p.kind === 'text') answer.content += p.value;
      else if (p.kind === 'thinking') answer.thinking += p.value;
      else if (p.kind === 'speed') answer.speed = p.value.per_second;
      else if (p.value === 'length') answer.note = 'It reached its length limit.';
      else if (p.value === 'stopped') answer.note = 'Stopped.';
      show();
    };
    try { await invoke('chat_send', { baseUrl: m.base, model: m.model, messages: sent, thinking: null, on }); } catch (e) { answer.note = String(e); }
    busy = null;
    chat.updated = new Date().toISOString();
    show(); tick(state.status);
    await call('chat_save', { chat });
  }
  let was;
  function tick(s) {
    const m = running();
    fill(top, [m, s?.server.phase], () => m ? [h('span.dot.on'), h('b.cut', {}, m.model), h('span.soft.small', {}, `on this computer · :${s.server.port}`)] : h('span.soft', {}, s?.server.phase === 'starting' ? 'The model is loading…' : 'No model is running'));
    button.textContent = busy ? 'Stop' : 'Send'; button.disabled = !m && !busy; input.disabled = !m;
    if (was !== !!m && !chat) draw();
    was = !!m;
  }
  return { el, tick, show: async () => { if (!chats.length) { chats = await call('chats') ?? []; drawList(); } draw(); setTimeout(() => input.focus()); } };
}
