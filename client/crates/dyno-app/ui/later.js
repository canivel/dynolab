// Screens the Mac has and this version doesn't yet. Each says what it will do, and where to do it today.
import { h, go } from './app.js';
const WHAT = {
  Lab: ['Look inside a model', 'Read a model’s activations, train probes, change what it represents and compare the result.', 'The Mac version uses MLX, which only runs on Apple computers. Here it needs a llama.cpp that can export activations.'],
  Execution: ['Watch every request', 'See each request to a model as it runs: what was sent, its thinking, its answer and its tool calls.', 'For an agent test, Agents → Room & Observer already shows all of this.'],
  Browser: ['A browser agents can use', 'Let a model read and use web pages while you watch, within limits you choose.', null],
  Router: ['Send each request to the right model', 'Put several models behind one address and choose between them by rules.', null],
  Pools: ['Share a model across computers', 'Join this computer’s GPU to others to run a model too big for one of them.', 'The separate GPU pool client for Windows does this today. It will be retired once this screen replaces it.'],
};
export function create(tab) {
  const [title, text, note] = WHAT[tab];
  return { el: h('div.empty', {}, h('span.badge', {}, 'Not in this version yet'), h('h1', {}, title), h('p.soft', {}, text), note && h('p.small.soft', {}, note),
    h('button', { onclick: () => go('Agents') }, 'Go to Agents')) };
}
