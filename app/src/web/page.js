'use strict';
// Everything that comes from the desk is put in as text, never as a part of the page.
const $ = s => document.querySelector(s);
const main = $('main'), nav = $('nav'), box = $('dialog');
let W = {}, now = null, came = 0, view = 'stations', several = false, minutes = 30, shown = '', timer = 0;
const chosen = new Set();

function el(tag, props, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (k === 'class') e.className = v; else if (k.startsWith('on')) e[k] = v; else if (k in e) e[k] = v; else e.setAttribute(k, v);
  }
  e.append(...kids.flat().filter(k => k !== null && k !== undefined && k !== false));
  return e;
}
// a name or a path inside our text keeps its own order when that is read from right to left
let turned = false;
const own = s => turned && s ? '\u2068' + s + '\u2069' : s;
const button = (text, f, cls, off) => el('button', { type: 'button', class: cls || '', disabled: !!off, onclick: once(f) }, text);
const check = (text, on, f) => el('label', { class: 'check' }, el('input', { type: 'checkbox', checked: on, onchange: e => f(e.target.checked) }), text);
const field = (text, input) => el('label', { class: 'field' }, text, input);
const say = (text, cls) => el('p', { class: cls || '' }, text);
// a second tap isn't a second order
const once = f => async e => {
  const b = e.currentTarget;
  if (b.busy) return;
  b.busy = true;
  try { await f(e); } finally { setTimeout(() => { b.busy = false; }, 400); }
};

class Out extends Error {}
async function ask(what, body) {
  const r = await fetch('/api/' + what, { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Pogue': '1' }, body: JSON.stringify(body || {}), credentials: 'same-origin', cache: 'no-store' });
  if (r.status === 401) { await begin(); throw new Out(); }
  if (!r.ok) throw new Error(String(r.status));
  const a = await r.json();
  if (a && a.error !== undefined && a.error !== null && Object.keys(a).length === 1) throw Object.assign(new Error(a.error), { said: true });
  return a;
}
// an order: what went wrong is shown, and the stations are looked at again
async function order(what, body) {
  try { await ask(what, body); await look(); return true; } catch (e) { complain(e); return false; }
}
function complain(e) {
  if (e instanceof Out) return;
  const d = el('div', { class: 'bad' }, e.said ? e.message : W.gone || '…');
  $('#notices').append(d);
  setTimeout(() => d.remove(), 8000);
}

const clock = s => { const h = Math.floor(s / 3600), m = Math.floor(s / 60) % 60, p = n => String(n).padStart(2, '0'); return h ? h + ':' + p(m) + ':' + p(s % 60) : m + ':' + p(s % 60); };
const time = s => s.unlimited ? W.unlimited : clock(left(s));
const left = s => s.counts ? Math.max(0, s.left - Math.floor((performance.now() - came) / 1000)) : s.left;
const station = id => now && now.stations.find(s => s.id === id);

function open(...kids) {
  box.replaceChildren(...kids.flat().filter(Boolean));
  if (!box.open) box.showModal();
  box.scrollTop = 0;
}
const shut = () => { if (box.open) box.close(); };
box.onclose = () => { if (!several && view === 'stations') { chosen.clear(); draw(true); } };
const closer = () => el('div', { class: 'row' }, button(W.close, shut));
function sure(title, names, text, yes, f, more) {
  open(el('h2', {}, title), names ? el('p', {}, el('b', {}, names)) : null, text ? say(text) : null, more || null,
    el('div', { class: 'row' }, button(yes, async () => { shut(); await f(); }, 'bad'), button(W.cancel, shut)));
}

// ------------------------------------------------------------------------------------------------------- the stations

const ORDERS = ['name', 'time', 'state', 'player', 'game'];
let sort = 'name', held = null;
try { sort = ORDERS.includes(localStorage.getItem('sort')) ? localStorage.getItem('sort') : 'name'; } catch { /* a phone that keeps nothing */ }
// while several are chosen they stay where they are: nobody taps one that has just taken another's place
function inOrder() {
  const list = now.orders[sort].map(i => now.stations[i]);
  if (!several) held = null;
  else if (held) list.sort((a, b) => (held.indexOf(a.id) + 1 || 1e9) - (held.indexOf(b.id) + 1 || 1e9));
  else held = list.map(s => s.id);
  return list;
}

function tiles() {
  const list = inOrder();
  const top = [];
  for (const a of now.asking) {
    top.push(el('div', { class: 'line' }, el('span', {}, el('b', {}, own(a.name)), ' ', el('span', { class: 'dim' }, own(a.address))), button(W.add, () => order('answer', { id: a.id, yes: true }), 'go'), button(W.dont_add, () => order('answer', { id: a.id, yes: false }))));
  }
  if (top.length) top.unshift(el('h3', {}, W.waiting));
  if (!list.length) return [...top, el('h2', {}, W.no_stations), button(W.add_station, pair, 'go wide')];
  const up = list.filter(s => s.color === 'red');
  top.push(el('div', { class: 'row' },
    button(W.several, () => { several = !several; if (!several) chosen.clear(); draw(true); }, several ? 'on' : ''),
    several && button(W.all, () => { list.forEach(s => chosen.add(s.id)); draw(true); }),
    up.length > 0 && button(W.time_up, () => { several = true; chosen.clear(); up.forEach(s => chosen.add(s.id)); draw(true); })));
  if (list.length > 1) top.push(el('label', { class: 'sort' }, W.sort, el('select', { onchange: e => { sort = e.target.value; held = null; try { localStorage.setItem('sort', sort); } catch { /* it is only kept until the page is closed */ } draw(true); } },
    Object.keys(now.orders).sort((a, b) => ORDERS.indexOf(a) - ORDERS.indexOf(b)).map(o => el('option', { value: o, selected: o === sort }, W['order_' + o])))));
  const all = el('div', { class: 'tiles' }, list.map(s => el('button', {
    type: 'button', class: 'tile ' + s.color + (chosen.has(s.id) ? ' chosen' : '') + (s.marked ? ' marked' : ''), 'aria-pressed': String(chosen.has(s.id)),
    onclick: () => {
      if (!several) { chosen.clear(); chosen.add(s.id); return sheet(); }
      chosen.has(s.id) ? chosen.delete(s.id) : chosen.add(s.id);
      draw(true);
    },
  }, el('b', {}, own(s.name)), s.customer && s.customer.name ? el('span', {}, own(s.customer.name)) : s.player && s.player !== s.name ? el('span', {}, own(s.player)) : null, el('small', {}, s.says), s.game ? el('small', {}, own(s.game)) : null,
     el('span', { class: s.clock && s.unlimited ? 'time word' : 'time', 'data-id': s.id }, s.clock ? time(s) : '–'), s.line ? el('small', {}, s.line) : null)));
  const act = several && chosen.size ? el('div', { class: 'row' }, button(names(), sheet, 'info wide')) : null;
  return [...top, all, act, el('h3', {}, W.log), log(now.latest)];
}
const names = () => [...chosen].map(id => own((station(id) || {}).name)).filter(Boolean).join(', ');
const log = lines => el('div', { class: 'log' }, lines.map(l => el('div', {}, el('time', {}, l.when), l.icon + ' ' + l.text)));

// what can be done with the chosen ones, as they are at this moment
function sheet() {
  const all = [...chosen].map(station).filter(Boolean), there = all.filter(s => s.connected), one = all.length === 1 ? all[0] : null;
  if (!all.length) return;
  const to = there.map(s => ({ id: s.id, session: s.session }));
  const busy = there.some(s => s.session), can = there.length > 0;
  const give = (what, more) => { shut(); return theirs_too('give', { what, to, minutes, unlimited: endless, ...more }); };
  const n = el('input', { type: 'number', class: 'short', min: 1, max: 10080, value: minutes, inputMode: 'numeric', 'aria-label': W.minutes, oninput: e => { minutes = Math.min(10080, Math.max(1, Math.floor(+e.target.value) || 1)); endless = false; mark(); } });
  // chosen each time anew: nobody gets it because the one before did
  let endless = false;
  const quick = [15, 30, 60].map(m => button(String(m), () => { minutes = m; n.value = m; endless = false; mark(); })), none = button(W.unlimited, () => { endless = !endless; mark(); });
  const first = el('button', { type: 'button', class: 'go wide', onclick: once(() => busy ? give(sets() ? 'time' : 'add') : theirs('start', p1)) });
  const paid = there.length > 0 && there.every(s => s.credit), sets = () => !endless && !paid && there.filter(s => s.session).every(s => s.unlimited), set = button(W.set_time, () => give('time'));
  const mark = () => {
    quick.forEach(b => b.classList.toggle('on', !endless && +b.textContent === minutes));
    none.classList.toggle('on', endless);
    first.textContent = endless ? busy ? W.go_on_unlimited : W.start_unlimited : !busy ? W.start : sets() ? W.set_time : W.add_time;
    set.hidden = endless || sets();
  };
  mark();
  const name = el('input', { maxLength: 15, autocomplete: 'off' }), fixed = el('input', { type: 'checkbox' });
  const who = one && one.connected && one.names, asks = [field(W.name_optional, name), el('label', { class: 'check' }, fixed, W.fixed)];
  const free = one && one.takes && !busy, both = f => el('div', {}, f.box, f.none);
  const p1 = picker(busy ? null : asks), p2 = picker(busy ? asks : null);
  const theirs = (what, p) => p.open() ? complain({ said: true, message: W.choose_one }) : give(what, p.id() ? { customer: p.id() } : { name: name.value, fixed: fixed.checked });
  const destroys = all.every(s => s.customer) ? W.kept_text : all.some(s => s.customer) ? W.destroys + ' ' + W.kept_text : W.destroys;
  const text = el('textarea', { rows: 2, maxLength: 300, placeholder: W.message_hint });
  const facts = one ? [[W.customer, one.customer && one.customer.name], [W.player, one.player], [W.game, one.game], [W.time_left, one.clock ? time(one) : ''], [W.address, one.address]].filter(f => f[1]) : [];
  open(
    el('h2', {}, names()), one ? say(one.says) : null, facts.map(f => el('div', {}, el('span', { class: 'dim' }, f[0] + ': '), own(f[1]))), one && one.why ? say(one.why, 'warn') : null,
    can && [
      there.some(s => s.stuck) ? el('div', { class: 'row' }, button(W.try_again, () => give('again'), 'info'), button(W.start_anyway, () => give('anyway'))) : null,
      el('h3', {}, W.minutes), el('div', { class: 'row' }, quick, n, none),
      free ? both(p1) : who && !busy ? asks : null,
      el('div', { class: 'row' }, first),
      busy ? el('div', { class: 'row' }, button(W.new, () => sure(W.new_sure, names(), destroys, all.every(s => s.customer) ? W.new_theirs : W.new_yes, () => theirs('new', p2), one && one.takes ? both(p2) : who ? el('div', {}, asks) : null), 'bad wide')) : null,
      el('div', { class: 'row' },
        there.some(s => s.can_lock) && button(W.lock, () => give('lock')), there.some(s => s.can_unlock) && button(W.unlock, () => give('unlock')),
        busy && !paid && set, paid && button(W.log_off, () => sure(W.log_off, names(), W.log_off_text, W.log_off, () => give('off'))), busy && button(W.end, () => sure(W.end_sure, names(), destroys, all.every(s => s.customer) ? W.end_theirs : W.end_yes, () => give('end'))),
        one && one.running && one.running.length > 0 && !one.running.every(r => r.closing) && button(W.close_game, () => close_game(one, to)), busy && who && button(W.rename_player, () => rename(one, to)), busy && one && one.takes && !one.customer && button(W.keep_customer, () => keep(one, to)),
        one && one.customer && button(W.their_page, () => customer(one.customer.id))),
      el('h3', {}, W.message), text, el('div', { class: 'row' }, button(W.send_message, () => { if (!text.value.trim()) return; shut(); return order('message', { to, text: text.value }); })),
    ].flat(),
    el('div', { class: 'row' },
      one && one.games && button(W.games_settings, () => settings(one.id)), button(W.send_games, () => { shut(); go('games'); }), there.some(s => s.readies) && button(W.get_ready, () => give('ready')),
      there.some(s => s.update) && button(W.update, () => { shut(); return order('update', { what: 'send', to }); }),
      one && button(W.take_off, () => sure(own(one.name), '', W.take_off_text, W.take_off_yes, async () => { chosen.clear(); await order('remove', { id: one.id }); }))),
    closer());
}
// an order that may have to be asked about first, as a customer may still be elsewhere
async function theirs_too(what, body) {
  try {
    const r = await ask(what, body);
    if (r && r.sure) return sure(W.all_the_same, '', r.sure, W.all_the_same, () => theirs_too(what, { ...body, all_the_same: true }));
    await look();
    return true;
  } catch (e) { complain(e); return false; }
}
// a customer found by a few letters; `none`: what is asked when it is nobody
function picker(none) {
  let id = '', n = 0;
  const f = el('input', { type: 'search', maxLength: 100, autocomplete: 'off', placeholder: none === undefined ? '' : W.new_visitor }), list = el('div', {}), rest = el('div', {}, none);
  const show = async () => {
    const mine = ++n;
    id = '';
    rest.hidden = !!f.value.trim();
    if (!f.value.trim()) return list.replaceChildren();
    let d;
    try { d = await ask('customers', { find: f.value }); } catch (e) { return complain(e); }
    if (mine !== n) return;
    list.replaceChildren(...d.customers.slice(0, 5).map(c => button(own(c.name) + '  ' + c.last, () => { n++; id = c.id; f.value = c.name; list.replaceChildren(); }, 'wide')), ...(d.customers.length ? [] : [say(W.no_customer, 'dim')]));
  };
  f.oninput = show;
  return { box: el('div', {}, field(W.customer, f), list), none: rest, id: () => id, open: () => !id && !!f.value.trim() };
}
async function keep(s, to) {
  try { await ask('hold', { to }); } catch (e) { return complain(e); }
  const name = el('input', { maxLength: 100, value: s.player && s.player !== s.name ? s.player : '', autocomplete: 'off' }), p = picker();
  open(el('h2', {}, W.keep_customer), el('p', {}, el('b', {}, own(s.name))), say(W.keep_text), field(W.somebody_new, name), el('div', { class: 'row' }, button(W.keep_it, () => {
    if (!name.value.trim()) return;
    shut();
    return theirs_too('keep', { to, name: name.value });
  }, 'go')), el('h3', {}, W.from_list), p.box, el('div', { class: 'row' }, button(W.keep_it, () => {
    if (!p.id()) return;
    shut();
    return theirs_too('keep', { to, customer: p.id() });
  }, 'go'), button(W.cancel, shut)));
}
async function customer(id) {
  let d;
  try { d = await ask('customer', { id }); } catch (e) { return complain(e); }
  const c = d.credit, again = async b => { try { await ask('credit', { id, ...b }); await customer(id); } catch (e) { complain(e); } };
  const login = el('input', { value: c.login, maxLength: 100, autocapitalize: 'off', autocomplete: 'off' }), pin = el('input', { type: 'password', inputMode: 'numeric', maxLength: 12, autocomplete: 'new-password' });
  const g = amount(c);
  open(el('h2', {}, own(d.name)), d.at ? say(d.at, 'dim') : null, d.figures.map(f => el('div', { class: 'line' }, el('span', { class: 'dim' }, f[0]), el('b', {}, own(f[1])))),
    el('h3', {}, W.credit), el('p', {}, el('b', {}, c.balance)), c.lines.map(l => say(own(l), 'dim')),
    c.open ? el('div', { class: 'row' }, button(W.log_off, () => sure(W.log_off, own(d.name), W.log_off_text, W.log_off, () => again({ what: 'off' })))) : null,
    g.box, el('div', { class: 'row' }, button(W.add_credit, () => again({ what: 'add', ...g.is() }), 'go'), button(W.take_credit, () => { const is = g.is(); sure(W.take_credit, own(d.name), g.says(), W.take_sure, () => again({ what: 'take', ...is })); })),
    field(W.login, login), field('PIN', pin), el('div', { class: 'row' }, button(W.save, () => again({ what: 'login', login: login.value, pin: pin.value }))),
    c.changes.length ? [el('h3', {}, W.happened), el('div', { class: 'log' }, c.changes.map(x => el('div', {}, el('time', {}, x.when), own(x.text))))] : null, closer());
}
// credit, a pass, or no limit
function amount(d) {
  let sort = 'credit', much = 60;
  const n = el('input', { type: 'number', class: 'short', min: 1, value: much, inputMode: 'numeric', 'aria-label': W.minutes, oninput: e => { much = Math.max(1, Math.floor(+e.target.value) || 1); mark(); } });
  const pick = (s, m, text) => { const b = button(text, () => { sort = s; if (m) { much = m; n.value = m; } mark(); }); b.is = () => sort === s && (!m || much === m); return b; };
  const all = [...d.amounts.map(a => pick('credit', a[0], a[1])), pick('unlimited', 0, W.unlimited)], passes = d.passes.map(a => pick('pass', a[0], a[1]));
  const mark = () => [...all, ...passes].forEach(b => b.classList.toggle('on', b.is()));
  mark();
  return { box: el('div', {}, el('div', { class: 'row' }, all), el('div', { class: 'row' }, el('span', { class: 'dim' }, W.pass), passes), field(W.minutes, n)), is: () => ({ sort, minutes: much }), says: () => ([...all, ...passes].find(b => b.is()) || { textContent: much + ' min' }).textContent };
}
function close_game(s, to) {
  const which = s.running.length > 1 ? el('select', {}, s.running.map(r => el('option', { value: r.id }, own(r.title))), el('option', { value: '' }, W.all_games)) : null;
  sure(W.close_game_sure, own(s.name) + (which ? '' : ': ' + own(s.running[0].title)), W.close_game_text, W.close_game_yes, () => order('close_game', { to, game: which ? which.value : s.running[0].id }), which);
}
function rename(s, to) {
  const name = el('input', { maxLength: 15, value: s.player, autocomplete: 'off' }), fixed = el('input', { type: 'checkbox', checked: s.fixed });
  open(el('h2', {}, W.rename_player), field(W.name, name), el('label', { class: 'check' }, fixed, W.fixed),
    el('div', { class: 'row' }, button(W.rename, () => { if (!name.value.trim()) return; shut(); return order('give', { what: 'rename', to, name: name.value, fixed: fixed.checked }); }, 'go'), button(W.cancel, shut)));
}

async function pair() {
  let list = [];
  const address = el('input', { maxLength: 200, autocapitalize: 'off', autocomplete: 'off' }), code = el('input', { maxLength: 12, inputMode: 'numeric', autocomplete: 'off' });
  const said = el('p', { class: 'warn' }), found = el('div', {});
  const add = button(W.add, async () => {
    said.textContent = '';
    try {
      const { id } = await ask('pair', { address: address.value, code: code.value });
      for (let n = 0; n < 60; n++) {
        await new Promise(r => setTimeout(r, 700));
        const r = await ask('paired', { id });
        if (!r.wait) { shut(); return await look(); }
      }
    } catch (e) { said.textContent = e.said ? e.message : W.gone; code.value = ''; }
  }, 'go');
  open(el('h2', {}, W.add_station), say(W.add_text), found, field(W.address, address), field(W.code, code), said, el('div', { class: 'row' }, add, button(W.cancel, shut)));
  while (box.open && found.isConnected) {
    try { list = await ask('found'); } catch (e) { return complain(e); }
    found.replaceChildren(...(list.length ? [el('h3', {}, W.found)] : []), ...list.map(f => button(own(f.name) + '  ' + own(f.address), () => { address.value = f.address; code.focus(); })));
    await new Promise(r => setTimeout(r, 3000));
  }
}

async function settings(id) {
  const s = station(id);
  if (!s) return;
  let d;
  try { d = await ask('station', { id }); } catch (e) { return complain(e); }
  const set = b => order('set', { id, ...b });
  const name = el('input', { value: s.name, maxLength: 40, onchange: e => set({ what: 'name', value: e.target.value }) });
  const one = x => {
    const save = value => set({ what: 'setting', name: x.name, value });
    if (x.takes.type === 'on') return check(x.label, x.value === true, save);
    if (x.takes.type === 'one') return field(x.label, el('select', { onchange: e => save(e.target.value) }, x.takes.of.map(o => el('option', { value: o[0], selected: o[0] === x.value }, o[1]))));
    if (x.takes.type === 'number') return field(x.label, el('input', { type: 'number', min: x.takes.from, max: x.takes.to, value: x.value, onchange: e => save(Math.trunc(+e.target.value)) }));
    // with room for Pogue's own text
    const long = x.takes.longest > 60;
    return field(x.label, el(long ? 'textarea' : 'input', { ...(long && { rows: Math.ceil(x.takes.hint.length / 25) || 1 }), maxLength: x.takes.longest, value: x.value, placeholder: x.takes.hint, onchange: e => save(long ? e.target.value.replace(/\s*\n\s*/g, ' ') : e.target.value) }));
  };
  const first = el('input', { type: 'password', autocomplete: 'off', maxLength: 100 }), second = el('input', { type: 'password', autocomplete: 'off', maxLength: 100 }), said = el('p', { class: 'warn' });
  const other = el('select', { onchange: e => { const o = e.target.value; if (o) sure(W.like, own(s.name) + (turned ? ' → ' : ' ← ') + own(e.target.selectedOptions[0].textContent), '', W.start, () => order('like', { id, other: o })); } }, el('option', { value: '' }, '–'), d.others.map(o => el('option', { value: o.id }, own(o.name))));
  open(el('h2', {}, own(s.name)), d.line ? say(d.line, 'dim') : null,
    el('h3', {}, W.games), say(W.sees, 'dim'),
    d.games.map(g => el('div', { class: 'line' }, check(own(g.title), g.shown, v => set({ what: 'show', game: g.id, on: v })), el('span', { class: 'dim' }, g.kind),
      g.sent ? button(W.remove_game, () => sure(own(g.title), '', W.when_free, W.remove_it, () => order('set', { id, what: 'remove', game: g.id }))) : null)),
    el('h3', {}, W.settings), field(W.name, name), d.settings.map(g => [g.heading ? el('h3', {}, g.heading) : null, g.settings.map(one)]).flat(2),
    d.others.length ? field(W.like, other) : null,
    el('h3', {}, W.owner_code), field(W.new_code, first), field(W.again, second), said,
    el('div', { class: 'row' }, button(W.set_code, () => {
      said.textContent = first.value.length < 4 ? W.too_short : first.value !== second.value ? W.not_same : '';
      if (said.textContent) return;
      shut();
      return set({ what: 'code', value: first.value });
    })), closer());
}

// ------------------------------------------------------------------------------------------------------- the other pages

const ticked = new Set();
let at = '', person = '', find = '', where = '', far = 100;
// the lines of the log that are here, and how far the log had come then
let logs = { key: null, rev: '', lines: [], more: false };
// a page that says what it shows (`token`) isn't put together again while that is what is on the screen
const pages = {
  stations: async force => { const token = 'stations ' + stamp; return !force && token === done ? null : Object.assign(tiles(), { token }); },
  games: async () => {
    const d = await ask('games');
    for (const t of [...ticked]) if (!d.games.some(g => g.id === t)) ticked.delete(t);
    const to = d.stations.filter(s => !chosen.size || chosen.has(s.id)), ids = to.map(s => ({ id: s.id }));
    const again = () => draw(true);
    return [el('h2', {}, W.games), d.games.length ? null : say(W.no_games, 'dim'),
      d.games.map(g => el('div', { class: 'line' }, check(own(g.title), ticked.has(g.id), v => { v ? ticked.add(g.id) : ticked.delete(g.id); again(); }), el('span', { class: 'dim' }, g.kind + ' ' + own(g.size)))),
      ticked.size ? field(W.at, el('select', { onchange: e => { at = e.target.value; } }, el('option', { value: '' }, W.now), [...Array(24).keys()].map(h => el('option', { value: h, selected: at !== '' && +at === h }, String(h).padStart(2, '0') + ':00')))) : null,
      el('div', { class: 'row' }, button(W.send + ': ' + to.length, async () => { if (await order('send_games', { to: ids, games: [...ticked], at: at === '' ? null : +at })) { ticked.clear(); again(); } }, 'go', !ticked.size || !to.length),
        to.some(s => s.going) && button(W.stop_sending, () => order('stop_games', { to: to.filter(s => s.going).map(s => ({ id: s.id })) }))),
      el('h3', {}, W.stations), to.map(s => el('div', { class: 'line' }, el('span', {}, own(s.name), s.failed ? say(s.failed, 'warn') : null), el('span', { class: 'dim' }, s.line)))];
  },
  updates: async () => {
    const d = await ask('updates'), f = await ask('files'), up = (what, more) => () => order('update', { what, ...more });
    return [el('h2', {}, W.updates), el('div', { class: 'row' }, el('span', { class: 'dim' }, d.looking ? '…' : d.looked || ''), button(W.look, up('look'), '', d.looking || d.coming)), d.error ? say(d.error, 'warn') : null,
      d.coming ? [say(d.coming.title + ' ' + d.coming.have), el('progress', { max: 100, value: d.coming.percent || 0 }), button(W.stop, up('stop'))] : null,
      !d.coming && d.missing.length ? [say(d.missing.join(', ')), button(W.download, up('fetch'), 'go')] : null,
      el('div', { class: 'row' }, button(W.update_all, up('send'), 'go', !d.ready), d.stoppable && button(W.stop_updates, up('stop_sending'))),
      check(W.install, d.install, v => order('update', { what: 'install', on: v })),
      d.stations.map(s => el('div', { class: 'line' }, el('span', {}, own(s.name), ' ', el('span', { class: 'dim' }, own(s.version || '')), s.why ? say(s.why, 'warn') : null), el('span', { class: 'dim' }, s.line))),
      el('h2', {}, W.files), f.error ? say(f.error, 'warn') : null, f.rows.map(r => el('div', { class: 'line' }, el('span', {}, r.title), el('span', { class: 'dim' }, own(r.size) + ' · ' + r.here))),
      f.fetching ? el('div', { class: 'row' }, el('span', {}, f.left), button(W.stop, () => order('files', { what: 'stop' }))) : f.missing ? button(f.missing, () => order('files', { what: 'on', on: true }), 'go', f.looking) : null,
      el('div', { class: 'row' }, button(W.look, () => order('files', { what: 'look' }), '', f.looking)), check(W.keep, f.on, v => order('files', { what: 'on', on: v }))].flat();
  },
  log: async force => {
    // only the newest are asked for again, and the older ones when those have changed
    const key = find + '\n' + where + '\n' + far;
    const first = await ask('log', { find, id: where, skip: 0, rev: logs.key === key ? logs.rev : '' });
    if (!first.same) {
      let lines = first.lines, more = first.more;
      for (let skip = 100; skip < far && more; skip += 100) { const d = await ask('log', { find, id: where, skip }); lines = lines.concat(d.lines); more = d.more; }
      logs = { key, rev: first.rev, lines, more };
    }
    const { lines, more } = logs, token = 'log ' + stamp + ' ' + logs.rev + ' ' + key;
    if (!force && token === done) return null;
    return Object.assign([el('h2', {}, W.log), field(W.search, el('input', { type: 'search', id: 'find', value: find, maxLength: 100, onchange: e => { find = e.target.value; far = 100; draw(true); } })),
      field(W.stations, el('select', { onchange: e => { where = e.target.value; far = 100; draw(true); } }, el('option', { value: '' }, '–'), now.stations.map(s => el('option', { value: s.id, selected: s.id === where }, own(s.name))))),
      lines.length ? log(lines) : say(W.nothing, 'dim'), more ? button(W.older, () => { far += 100; draw(true); }) : null], { token });
  },
  customers: async () => {
    const d = await ask('customers', { find: person });
    return [el('h2', {}, W.customers), field(W.search, el('input', { type: 'search', value: person, maxLength: 100, onchange: e => { person = e.target.value; draw(true); } })),
      d.customers.length ? d.customers.map(c => el('div', { class: 'line' }, button(own(c.name), () => customer(c.id)), el('span', { class: 'dim' }, c.last))) : say(W.no_customer, 'dim'), d.more ? say('…', 'dim') : null];
  },
  codes: async () => {
    const d = await ask('codes'), g = amount(d), code = el('input', { maxLength: 40, autocapitalize: 'characters', autocomplete: 'off', placeholder: W.made_up }), days = el('input', { type: 'number', class: 'short', min: 0, max: 3650, value: 0, inputMode: 'numeric' });
    const many = el('select', { onchange: e => { needs.hidden = e.target.value !== '1'; } }, el('option', { value: '' }, W.one_place), el('option', { value: '1' }, W.many_people)), tick = el('input', { type: 'checkbox', checked: true }), needs = el('label', { class: 'check', hidden: true }, tick, W.needs_account);
    return [el('h2', {}, W.codes), d.codes.length ? d.codes.map(c => el('div', { class: 'line' }, el('b', { dir: 'ltr' }, c.code), el('span', { class: 'dim' }, c.line), button('×', () => sure(W.delete_code, own(c.code), W.delete_code_text, W.delete, async () => { await order('credit', { what: 'drop', id: c.id }); draw(true); })))) : say(W.no_codes, 'dim'),
      el('h3', {}, W.new_guest_code), many, needs, g.box, field(W.code, code), field(W.days, days),
      el('div', { class: 'row' }, button(W.make_code, async () => {
        try { const r = await ask('credit', { what: 'code', many: many.value === '1', needs: tick.checked, code: code.value, days: Math.trunc(+days.value) || 0, ...g.is() }); await draw(true); open(el('h2', { dir: 'ltr' }, r.code), closer()); } catch (e) { complain(e); }
      }, 'go'))];
  },
  more: async () => {
    const r = now.reports ? await ask('reports') : [], b = await ask('backup');
    return [el('h2', {}, W.more), el('div', { class: 'row' }, button(W.add_station, pair), button(W.customers, () => go('customers')), button(W.codes, () => go('codes'))),
      now.setups.length ? [el('h3', {}, W.setups), now.setups.map(s => el('div', { class: 'line' }, el('span', {}, s.text), button(W.end_it, () => sure(W.end_it, s.text, '', W.end_it, () => order('end_setup', { id: s.id })))))].flat() : null,
      el('h3', {}, W.reports), r.length ? r.map(x => el('div', { class: 'line' }, el('span', {}, own(x.title), ' ', el('span', { class: 'dim' }, own(x.station) + ', ' + own(x.when) + ', ' + own(x.what))), button(W.open, () => report(x)))) : say(W.no_reports, 'dim'),
      el('h3', {}, W.backups), say(b.text, 'dim'), b.can ? el('div', { class: 'row' }, button(W.back_up, () => order('backup', { now: true }))) : null,
      el('div', { class: 'row' }, el('a', { href: '/pogue-manager.crt' }, W.trust)),
      el('div', { class: 'row' }, button(W.sign_out, async () => { try { await ask('leave'); } catch (e) { complain(e); } location.assign('/'); }))].flat();
  },
};
async function report(x) {
  let d;
  try { d = await ask('report', { id: x.id }); } catch (e) { return complain(e); }
  const act = what => async () => { shut(); await order('report', { id: x.id, what }); draw(true); };
  open(el('h2', {}, x.title), say(W.report_text, 'dim'), el('pre', { dir: 'ltr' }, d.text.slice(0, 400000)), el('div', { class: 'row' }, button(W.report_send, act('send'), 'info', x.going), button(W.delete, act('delete')), button(W.close, shut)));
}

// ------------------------------------------------------------------------------------------------------- the frame

function go(v) { view = v; window.scrollTo(0, 0); return draw(true); }
let drawing = 0, done = null, stamp = 0, seen = null;
async function draw(force) {
  // whoever is typing or choosing isn't disturbed
  const a = document.activeElement;
  if (!force && a && main.contains(a) && ['INPUT', 'SELECT', 'TEXTAREA'].includes(a.tagName)) return;
  const mine = ++drawing;
  let page;
  try { page = await pages[view](force); } catch (e) { return complain(e); }
  if (mine !== drawing || !page) return;
  const kids = page.flat(3).filter(Boolean);
  done = page.token || null;
  const next = el('div', {}, kids), text = view + next.innerHTML;
  if (force || text !== shown) {
    const at = a && main.contains(a) ? [...main.querySelectorAll('button, input, select')].indexOf(a) : -1;
    main.replaceChildren(...next.childNodes);
    shown = text;
    if (at >= 0) { const b = main.querySelectorAll('button, input, select')[at]; if (b) b.focus({ preventScroll: true }); }
  }
  nav.replaceChildren(...['stations', 'games', 'updates', 'log', 'more'].map(v => button(W[v] + (v === 'more' && now.reports ? ' (' + now.reports + ')' : ''), () => { if (!several) chosen.clear(); return go(v); }, v === view ? 'on' : '')));
}
// what the desk said last; it says nothing again that is the same
async function look() {
  const a = await ask('look', now && seen ? seen : {});
  if (a.same) return draw(false);
  now = a;
  came = performance.now();
  seen = a.rev ? { rev: a.rev, ends: a.ends } : null;
  stamp++;
  for (const id of [...chosen]) if (!station(id)) chosen.delete(id);
  $('#head').textContent = now.head;
  $('#notices').replaceChildren(...now.notices.map(n => el('div', { class: n.bad ? 'bad' : '' }, n.text)));
  await draw(false);
}
async function loop() {
  clearTimeout(timer);
  if (document.hidden || nav.hidden) return;
  try { await look(); } catch (e) { if (!(e instanceof Out)) $('#head').textContent = W.gone; }
  clearTimeout(timer);
  if (!nav.hidden) timer = setTimeout(loop, 2000);
}
setInterval(() => { if (now) for (const t of document.querySelectorAll('.time[data-id]')) { const s = station(t.dataset.id); if (s && s.clock) t.textContent = time(s); } }, 500);
document.addEventListener('visibilitychange', loop);

async function begin() {
  clearTimeout(timer);
  nav.hidden = true;
  shut();
  const h = await (await fetch('/api/hello', { method: 'POST', headers: { 'Content-Type': 'application/json', 'X-Pogue': '1' }, body: '{}' })).json();
  W = h.words;
  document.documentElement.lang = h.language;
  turned = h.right_to_left;
  document.documentElement.dir = turned ? 'rtl' : 'ltr';
  const link = location.hash.slice(1), page = location.pathname.startsWith('/s/') ? location.pathname.slice(3) : '';
  if (h.state === 'in') {
    // the link has done what it was for
    history.replaceState(null, '', '/');
    now = await ask('look');
    came = performance.now();
    seen = now.rev ? { rev: now.rev, ends: now.ends } : null;
    stamp++;
    minutes = now.minutes;
    nav.hidden = false;
    await go('stations');
    if (page) { const r = await ask('link', { link: page }); if (r.station && station(r.station)) { chosen.add(r.station); sheet(); } }
    return loop();
  }
  if (h.state === 'out' && !link) return main.replaceChildren(say(W.out));
  const password = el('input', { type: 'password', autocomplete: 'current-password', maxLength: 100 }), name = el('input', { maxLength: 40, autocomplete: 'off' }), said = el('p', { class: 'warn' });
  const enter = async e => {
    e.preventDefault();
    said.textContent = '';
    try { await ask(h.state === 'out' ? 'join' : 'wake', { link, password: password.value, name: name.value }); await begin(); } catch (x) { password.value = ''; if (!(x instanceof Out)) said.textContent = x.said ? x.message : W.gone; }
  };
  main.replaceChildren(el('form', { onsubmit: enter }, say(h.state === 'out' ? W.join : W.asleep), h.state === 'out' ? field(W.phone_name, name) : null, field(W.password, password), said, el('button', { class: 'go wide' }, W.open)));
  password.focus();
}
window.addEventListener('hashchange', () => location.reload());
begin().catch(() => main.replaceChildren(say(W.gone || 'The desk can’t be reached.')));
