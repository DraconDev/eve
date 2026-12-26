'use strict';
const $ = id => document.getElementById(id);
const element = (tag, text, cls) => {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (cls) node.className = cls;
  return node;
};
function button(text, action, label) {
  const node = element('button', text);
  node.type = 'button';
  node.onclick = action;
  if (label) node.setAttribute('aria-label', label);
  return node;
}
function svgEl(viewBox, width, height, paths) {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', viewBox);
  svg.setAttribute('width', String(width));
  svg.setAttribute('height', String(height));
  svg.setAttribute('aria-hidden', 'true');
  for (const spec of paths) {
    const child = document.createElementNS(ns, spec.tag || 'path');
    for (const [k, v] of Object.entries(spec)) {
      if (k !== 'tag') child.setAttribute(k, String(v));
    }
    svg.append(child);
  }
  return svg;
}
function eveAvatar(size) {
  const icon = document.querySelector('.eve-mark').cloneNode(false);
  icon.width = icon.height = size;
  return icon;
}

const dialog = document.querySelector('dialog');
const input = $('prompt'), panel = $('panel'), mobile = matchMedia('(max-width:760px)');
const token = location.hash.slice(1) || sessionStorage.getItem('eve.token');
if (token) sessionStorage.setItem('eve.token', token);
history.replaceState(history.state, '', location.pathname);
const bytes = str => new TextEncoder().encode(str).length;
// Matches MAX_PROMPT_BYTES in web.rs.
const PROMPT_LIMIT = 32768;
const LIMIT_TEXT = PROMPT_LIMIT.toLocaleString('en-US') + ' bytes';

async function api(path, query = {}, body) {
  const qs = new URLSearchParams(query).toString();
  const url = '/api/v0/' + path + (qs ? '?' + qs : '');
  const response = await fetch(url, {
    headers: {'X-Eve-Token': token || ''},
    method: body == null ? 'GET' : 'POST',
    body,
    signal: AbortSignal.timeout(10000),
    redirect: 'error'
  });
  const data = await response.json();
  if (!response.ok) {
    const error = new Error(data.error || 'Request failed');
    error.status = response.status;
    throw error;
  }
  return data;
}

let workspace, view, modelsData = null, canvasState = null;
// The provider list could not be loaded, so the setup card may show without it.
let modelsFailed = false;
let archived = false, sending = false, approvalBusy = false;

const keyFor = (...parts) => JSON.stringify(['eve', workspace.root, ...parts]);
const read = (...parts) => JSON.parse(sessionStorage.getItem(keyFor(...parts)) || '{}');
const save = (value, ...parts) => sessionStorage.setItem(keyFor(...parts), JSON.stringify(value));

const prefs = (p, s) => {
  const server = s ? (p.session_prefs?.[s.key] || {}) : (p.prefs || {});
  const local = read('prefs', p.id, s?.key);
  return {...server, ...local};
};

function persistPref(p, s, change) {
  const merged = {...prefs(p, s), ...change};
  save(merged, 'prefs', p.id, s?.key);
  if (s) {
    p.session_prefs = p.session_prefs || {};
    p.session_prefs[s.key] = merged;
  } else {
    p.prefs = merged;
  }
  const query = s ? {project: p.id, key: s.key} : {project: p.id};
  const refresh = !s && p === view?.p && 'default_model' in change;
  if (refresh) modelsData = null;
  api('prefs', query, JSON.stringify(change)).catch(err => {
    if (refresh && p === view?.p) fail(err.message);
  }).finally(() => {
    if (refresh && p === view?.p) refreshModels(view);
  });
}

// A chat takes its first prompt as its name once opened here.
const label = (p, s) => prefs(p, s).name || (/^chat(-\d+)?$/.test(s?.title) ? 'Untitled chat' : s?.title) || p.name;
const draft = v => keyFor('draft', v.p.id, v.s.key);
const pendingModelKey = p => keyFor('selectedModel', p.id, 'new', activeProfile()?.id);
const pendingPolicyKey = p => keyFor('selectedPolicy', p.id, 'new', activeProfile()?.id);
const direct = p => p.sessions.some(s => s.key === '.');
const isRunning = v => ['running', 'stopping'].includes(v.run.state);

function normalizePolicy(raw) {
  const val = String(raw || '').trim().toLowerCase();
  if (val === 'allow-explicit' || val === 'yolo') return 'allow-explicit';
  if (val === 'deny') return 'deny';
  if (val === 'ask' || val === 'allow') return 'ask';
  return 'allow-explicit';
}

function activeProfile() {
  const list = workspace?.profiles?.items;
  if (!Array.isArray(list) || !list.length) return null;
  return list.find(p => p.id === workspace.profiles.active_id) || list[0];
}

function getPendingPolicy(p) {
  if (!workspace || !p) return 'allow-explicit';
  try {
    const raw = sessionStorage.getItem(pendingPolicyKey(p));
    if (raw) return normalizePolicy(raw);
  } catch {}
  return normalizePolicy(activeProfile()?.approval_policy || 'allow-explicit');
}

function setPendingPolicy(p, policy) {
  if (!workspace || !p) return;
  sessionStorage.setItem(pendingPolicyKey(p), normalizePolicy(policy));
}

function sessionPolicy(v = view) {
  if (!v?.s) return 'allow-explicit';
  if (v.s.key === 'new') return getPendingPolicy(v.p);
  return normalizePolicy(v.s.approval);
}

function profilePolicy() {
  return normalizePolicy(activeProfile()?.approval_policy || 'allow-explicit');
}

function policyMeta(code) {
  switch (code) {
    case 'ask':
      return {
        code: 'ask',
        shortLabel: 'Ask',
        fullLabel: 'Ask (confirm tools)',
        dotCls: 'ask',
        desc: 'Prompts in the approval dock before running cataloged tools.'
      };
    case 'deny':
      return {
        code: 'deny',
        shortLabel: 'Deny',
        fullLabel: 'Deny (tools disabled)',
        dotCls: 'deny',
        desc: 'Refuses cataloged tool execution in this session.'
      };
    default:
      return {
        code: 'allow-explicit',
        shortLabel: 'YOLO',
        fullLabel: 'YOLO (allow-explicit)',
        dotCls: 'done',
        desc: 'Valid cataloged tools run without confirmation (configured deny_tools and --sandbox bounds still apply).'
      };
  }
}

function getPendingModel(p) {
  if (!workspace || !p) return null;
  try {
    const raw = sessionStorage.getItem(pendingModelKey(p));
    if (!raw) return null;
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed.provider === 'string' && typeof parsed.model === 'string' && parsed.provider && parsed.model) {
      return parsed;
    }
  } catch {}
  return null;
}

function setPendingModel(p, selection) {
  if (!workspace || !p) return;
  if (!selection) sessionStorage.removeItem(pendingModelKey(p));
  else sessionStorage.setItem(pendingModelKey(p), JSON.stringify(selection));
}

function providerShort(id) {
  if (!id) return '';
  if (id === 'openai') return 'ChatGPT';
  if (id === 'gemini' || id === 'google') return 'Gemini';
  if (id === 'anthropic') return 'Claude';
  if (id === 'subq') return 'SubQ';
  if (id === 'openrouter') return 'OpenRouter';
  if (id === 'opencode') return 'OpenCode';
  if (id === 'opencode_go') return 'OpenCode Go';
  if (id === 'vercel_ai_gateway') return 'Vercel';
  if (id === 'kilocode') return 'Kilo Code';
  if (id === 'cline') return 'Cline';
  if (id === 'agnes') return 'Agnes';
  if (id === 'mistral') return 'Mistral';
  if (id === 'qwen_token_plan') return 'Qwen';
  if (id === 'zai') return 'ZAI';
  if (id === 'nvidia') return 'NVIDIA';
  return modelsData?.providers?.find(pr => pr.id === id)?.display_name || id;
}

function findModelInfo(providerId, modelId) {
  const prov = modelsData?.providers?.find(pr => pr.id === providerId);
  if (!prov) return null;
  return prov.models?.find(m => m.id === modelId) || null;
}

function resolvedActiveModel(v = view) {
  if (!workspace) return {mode: 'none', label: 'Local', configured: false, provider: null, model: null, info: null};
  if (workspace.demo) {
    return {
      mode: 'demo',
      label: 'Demo echo',
      pill: 'Demo echo · --demo',
      configured: true,
      provider: null,
      model: null,
      info: null
    };
  }
  const p = v?.p, s = v?.s;
  if (s?.key === 'new') {
    const pending = getPendingModel(p);
    if (pending) {
      const info = findModelInfo(pending.provider, pending.model);
      return {
        mode: 'draft',
        provider: pending.provider,
        model: pending.model,
        label: providerShort(pending.provider) + ' · ' + pending.model,
        pill: providerShort(pending.provider) + ' · ' + pending.model,
        configured: Boolean(modelsData?.providers?.some(pr => pr.id === pending.provider && pr.configured)),
        info
      };
    }
  }
  if (s?.provider && s?.model) {
    const info = findModelInfo(s.provider, s.model);
    return {
      mode: 'session',
      provider: s.provider,
      model: s.model,
      label: providerShort(s.provider) + ' · ' + s.model,
      pill: providerShort(s.provider) + ' · ' + s.model,
      configured: Boolean(modelsData?.providers?.some(pr => pr.id === s.provider && pr.configured)),
      info
    };
  }
  if (modelsData?.active?.provider && modelsData?.active?.model) {
    const a = modelsData.active;
    const info = findModelInfo(a.provider, a.model);
    return {
      mode: a.source,
      provider: a.provider,
      model: a.model,
      label: providerShort(a.provider) + ' · ' + a.model,
      pill: providerShort(a.provider) + ' · ' + a.model,
      configured: Boolean(a.configured),
      info
    };
  }
  const anyReady = modelsData?.providers?.some(pr => pr.configured);
  if (modelsData && (!anyReady || (modelsData.active && modelsData.active.configured === false))) {
    return {
      mode: 'none',
      provider: null,
      model: null,
      label: 'Select model',
      pill: anyReady
        ? (modelsData.active?.note || 'Multiple providers configured; select a model')
        : 'No provider connected · Open model selector to connect ChatGPT, Gemini, Claude, SubQ or Pi',
      configured: false,
      info: null
    };
  }
  return {
    mode: 'default',
    provider: null,
    model: null,
    label: p?.prefs?.default_model || 'Configured default',
    pill: p?.prefs?.default_model || 'Local workspace · Configured default',
    configured: Boolean(anyReady),
    info: null
  };
}

function sessionModelLabel(s, p) {
  if (workspace.demo) return 'Demo echo';
  if (s.provider && s.model) return providerShort(s.provider) + ' · ' + s.model;
  return p?.prefs?.default_model || 'Configured default';
}

function renderModelUI() {
  if (!view) return;
  const active = resolvedActiveModel(view);
  const btn = $('model');
  btn.replaceChildren();
  const dot = element('span', null, 'state-dot ' + (active.configured ? 'done' : 'waiting'));
  btn.append(dot, element('span', active.label));
  btn.append(svgEl('0 0 20 20', 13, 13, [
    {d: 'M5.5 7.5L10 12l4.5-4.5', fill: 'none', stroke: 'currentColor', 'stroke-width': '1.8', 'stroke-linecap': 'round', 'stroke-linejoin': 'round'}
  ]));

  renderRunControls(view);

  const wp = $('welcome-pill');
  wp.replaceChildren();
  wp.onclick = () => openModels();
  wp.title = active.pill;
  wp.append(eveAvatar(16), element('span', workspace.demo ? active.pill :
    modelsData?.providers?.some(pr => pr.configured) ? 'Choose a model to start →' : 'Connect a provider →'));
  firstRun(active);
  // The card and the pill say the same thing; only one may speak, and
  // neither before Eve knows what is connected.
  wp.hidden = !(modelsData || modelsFailed) || (active.configured && !workspace.demo) || !$('first-run').hidden;
}

/**
 * The one screen a new install sees, so it says the one thing to do.
 *
 * A chat needs a model before it needs anything else, and the failure
 * mode of a first run is silence: a composer that does nothing with no
 * explanation. The card names the single next action, says what leaves
 * the machine, and points at the file the key is written to — so the
 * first click is informed rather than hopeful.
 */
function firstRun(active) {
  const box = $('first-run');
  if (!box) return;
  const showIt = (modelsData || modelsFailed) && !active.configured && !workspace.demo && view?.s.key === 'new';
  box.replaceChildren();
  box.hidden = !showIt;
  if (!showIt) return;
  if (modelsData?.providers?.some(pr => pr.configured)) {
    const actions = element('div', null, 'actions');
    actions.append(button('Choose a model', () => openModels()), button('What runs locally?', () => openAbout()));
    box.append(element('b', 'Choose a model to start'),
      element('p', 'You have a provider connected. Pick the model this project should use; you can change it in any chat.', 'meta'), actions);
    controls();
    return;
  }
  const anyProvider = Boolean(modelsData?.providers?.length);
  box.append(
    element('b', 'Connect a provider to start'),
    element('p', anyProvider
      ? 'Eve runs locally; the model call is the only thing that leaves this machine, and the key is stored at ~/.config/eve/credentials.env (mode 0600).'
      : 'Eve ships the client, not the model. Add a provider key or point one at a local server — nothing else in the app needs the network.', 'meta')
  );
  const actions = element('div', null, 'actions');
  actions.append(button('Connect a provider', () => openConnect()));
  actions.append(button('What runs locally?', () => openAbout()));
  box.append(actions);
  controls();
}

async function refreshModels(v = view) {
  if (!v) return;
  const request = v.modelsRequest = Symbol();
  try {
    const query = v.discovering
      ? {project: v.p.id}
      : {project: v.p.id, key: v.s.key, session: v.s.id};
    const data = await api('models', query);
    if (view !== v || request !== v.modelsRequest) return;
    modelsData = data;
    renderModelUI();
    maybeOfferSetup();
  } catch {
    modelsFailed = true;
    if (view === v) renderModelUI();
  }
}

function notice(message = '', retry) {
  const wrap = $('status-wrap');
  wrap.classList.toggle('error', Boolean(retry) && view?.run.state !== 'partial');
  wrap.hidden = !message && !retry;
  $('status').textContent = message;
  $('retry').hidden = !retry;
  $('retry').onclick = retry || null;
}

// The answer to a click. The chat is read again every moment, and a plain
// notice can be gone before it was seen; this one stays until the next typing.
function tell(message) {
  if (view) view.flash = message;
  notice(message);
}

// The composer's status line sits behind an open dialog, so a failure raised
// from a panel is repeated inside the dialog that caused it.
function fail(message, retry) {
  notice(message, retry);
  if (!dialog.open) return;
  $('dialog-notice').textContent = message;
  $('dialog-notice').hidden = false;
}

function openSettings(section, title) {
  toggleMoreMenu(false);
  if (mobile.matches) navigation(false);
  openPanel(title, 'settings');
  for (const link of $('settings-nav').querySelectorAll('button')) {
    if (link.id === section) link.setAttribute('aria-current', 'page');
    else link.removeAttribute('aria-current');
  }
  $('settings-project').textContent = label(view.p) + '\nTrust ' + (view.p.trust || 'undecided') + ' · Default ' + policyMeta(profilePolicy()).shortLabel;
  $('panel-title').focus({preventScroll:true});
}

function openPanel(title, mode = false) {
  dialog.classList.toggle('settings-page', mode === 'settings');
  $('close').setAttribute('aria-label', mode === 'settings' ? 'Back to chat' : 'Close');
  panel.replaceChildren();
  $('dialog-notice').hidden = true;
  $('panel-title').textContent = title;
  dialog.classList.remove('drawer');
  dialog.classList.toggle('wide', mode === true || mode === 'wide');
  dialog.classList.toggle('palette', mode === 'palette');
  dialog.classList.toggle('hub', mode === 'hub');
  dialog.classList.toggle('setup', mode === 'setup');
  dialog.classList.toggle('connect', mode === 'connect');
  closeDockMenu();
  panel.scrollTop = 0;
  if (!dialog.open) dialog.showModal();
  dialog.scrollTop = 0;
}
$('close').onclick = () => dialog.close();
dialog.addEventListener('click', e => {
  if (e.target === dialog && dialog.classList.contains('drawer')) dialog.close();
});

function navigation(open) {
  document.body.classList.toggle('collapsed', !open && !mobile.matches);
  document.body.classList.toggle('open', open && mobile.matches);
  $('shade').hidden = !(open && mobile.matches);
  $('rail').inert = mobile.matches && !open;
  $('menu').setAttribute('aria-expanded', String(open));
  document.querySelector('main').inert = mobile.matches && open;
}
mobile.onchange = () => navigation(!mobile.matches);
$('menu').onclick = () => navigation(true);
$('shade').onclick = $('collapse').onclick = () => navigation(false);

function toggleMoreMenu(open) {
  const menu = $('more-menu');
  const btn = $('more');
  if (!menu || !btn) return;
  const next = open === undefined ? menu.hidden : Boolean(open);
  if (next) closeDockMenu();
  menu.hidden = !next;
  btn.setAttribute('aria-expanded', String(next));
}

document.addEventListener('click', e => {
  const menu = $('more-menu');
  const btn = $('more');
  if (!menu || menu.hidden) return;
  if (!menu.contains(e.target) && (!btn || !btn.contains(e.target))) {
    toggleMoreMenu(false);
  }
});

document.addEventListener('keydown', e => {
  if (dialog.open) return;
  if (e.key === 'Escape') {
    if (!$('more-menu').hidden) { toggleMoreMenu(false); $('more').focus(); return; }
    if (!$('canvas').hidden) { closeCanvas(); return; }
    if (mobile.matches) navigation(false);
  }
  if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k') {
    e.preventDefault();
    navigation(true);
    $('search').focus();
  }
});

function stateDotClass(stateText) {
  if (!stateText) return '';
  const lower = stateText.toLowerCase();
  if (lower.includes('running') || lower.includes('stopping')) return 'running';
  if (lower.includes('wait')) return 'waiting';
  if (lower.includes('fail') || lower.includes('error')) return 'failed';
  if (lower.includes('done') || lower.includes('completed')) return 'done';
  return '';
}

function row(p, s, info, active, selectRow) {
  const pref = prefs(p, s);
  const line = element('div', null, active ? 'row active' : 'row');
  const name = label(p, s);
  const btn = document.createElement('button');
  btn.type = 'button';
  btn.onclick = selectRow;
  btn.title = name;
  const titleWrap = element('div', null, 'row-title');
  if (!s && pref.color) {
    const dot = element('span', null, 'dot');
    dot.style.background = pref.color;
    titleWrap.append(dot);
  }
  if (s) {
    const st = stateDotClass(pref.state);
    if (st) titleWrap.append(element('span', null, 'state-dot ' + st));
  }
  const prefix = (pref.pin ? '★ ' : '') + (s ? '' : (pref.icon || '◇') + ' ');
  titleWrap.append(element('span', prefix + name, 'row-title-text'));
  btn.append(titleWrap);
  if (info) btn.append(element('small', info));
  line.append(btn, button('···', () => customize(p, s), 'Manage ' + name));
  return line;
}

function sorted(p) {
  return [...p.sessions].sort((a, b) => Number(!!prefs(p, b).pin) - Number(!!prefs(p, a).pin) || b.modified - a.modified);
}

function openHub() {
  const current = view;
  toggleMoreMenu(false);
  openPanel('Eve hub', 'hub');
  const visible = workspace.projects.filter(p => p === current.p || !prefs(p).hidden);
  const recent = visible.flatMap(p => p.sessions.filter(s => !prefs(p, s).archived)
    .map(s => ({p, s}))).sort((a, b) => b.s.modified - a.s.modified);
  const banner = element('div', null, 'hub-banner');
  const summary = element('div');
  summary.append(element('small', 'Current project'), element('strong', label(current.p)),
    element('span', current.p.root));
  const resume = button(current.s.key === 'new' ? 'Back to draft' : 'Resume chat', () => {
    dialog.close();
    if (mobile.matches) navigation(false);
    input.focus();
  });
  resume.append(svgEl('0 0 20 20', 16, 16, [{d:'M3 10H17M11 4L17 10L11 16',fill:'none',stroke:'currentColor','stroke-width':1.6}]));
  summary.append(resume);
  banner.append(summary);

  const shortcuts = element('div', null, 'hub-shortcuts');
  const entries = [
    ['New chat', $('new-session').querySelector('svg'), () => { if (!sending) select(current.p, 'new'); }, $('new-session').disabled],
    ['Search chats', 'M14 8.5A5.5 5.5 0 1 1 3 8.5A5.5 5.5 0 1 1 14 8.5M13 13L18 18', () => globalSearch()],
    ['Models', 'M10 2L18 6L10 10L2 6ZM2 10L10 14L18 10M2 14L10 18L18 14', () => openModelPicker()],
    ['Extensions', 'M10 2V6M10 14V18M2 10H6M14 10H18M5.7 5.7L8.5 8.5M11.5 11.5L14.3 14.3M14.3 5.7L11.5 8.5M8.5 11.5L5.7 14.3', openExtensions],
    ['Settings', 'M2 6H6M10 6H18M2 14H11M15 14H18M6 4H10V8H6ZM11 12H15V16H11Z', openProfilesAndSettings]
  ];
  for (const [name, path, action, disabled] of entries) {
    const link = button(name, action);
    link.disabled = Boolean(disabled);
    if (disabled) link.title = $('new-session').title;
    link.prepend(typeof path === 'string'
      ? svgEl('0 0 20 20', 18, 18, [{d:path, fill:'none', stroke:'currentColor','stroke-width':1.5}])
      : path.cloneNode(true));
    shortcuts.append(link);
  }
  const lists = element('div', null, 'hub-lists');
  const projects = element('section'), chats = element('section');
  const heading = element('div', null, 'line');
  const create = button('+ New', openCreateProject, 'Create project');
  create.disabled = $('add').disabled;
  heading.append(element('h3', 'Projects'), create);
  projects.append(heading);
  for (const p of visible) {
    const item = button(null, () => select(p, prefs(p).last));
    item.title = p.root;
    if (p === current.p) item.setAttribute('aria-current', 'true');
    item.append(element('span', label(p)), element('small', p.sessions.length + (p.sessions.length === 1 ? ' chat' : ' chats')));
    projects.append(item);
    if (!direct(p)) {
      const start = button('New chat here', () => select(p, 'new'));
      start.title = 'New chat in ' + p.root;
      start.disabled = sending;
      start.className = 'project-start';
      projects.append(start);
    }
  }
  chats.append(element('h3', 'Recent chats'));
  if (!recent.length) chats.append(element('p', 'Your first chat will appear here.', 'meta'));
  for (const {p, s} of recent.slice(0, 24)) {
    const item = button(null, () => select(p, s.key));
    item.title = label(p, s) + ' · ' + p.root;
    item.append(element('span', label(p, s)), element('small', label(p)));
    chats.append(item);
  }
  lists.append(projects, chats);
  panel.append(banner, shortcuts, lists);
  resume.focus();
}
$('hub').onclick = openHub;

function rail() {
  const {p, s} = view;
  const query = $('search').value.trim().toLowerCase();
  const projectLabel = label(p);
  const prof = activeProfile();
  const profileName = prof?.name || 'Default';
  const profileAccent = (prof?.accent && /^#[0-9a-f]{6}$/i.test(prof.accent)) ? prof.accent : '#14b8c4';
  $('hub').disabled = false;
  $('title').textContent = label(p, s);
  if ($('profile-title')) $('profile-title').textContent = profileName;
  if ($('profile-avatar')) {
    const av = $('profile-avatar');
    av.textContent = (profileName.trim()[0] || projectLabel.trim()[0] || 'E').toUpperCase();
    av.style.borderColor = profileAccent;
    av.style.color = profileAccent;
    av.style.background = profileAccent + '22';
  }
  $('subtitle').textContent = projectLabel + ' · ' + (workspace.demo ? 'Demo' : 'Local') +
    (p.trust ? ' · trust ' + p.trust : '');
  $('subtitle').title = p.root;
  $('subtitle').setAttribute('aria-label', 'Folder: ' + p.root);
  renderModelUI();
  $('new-session').disabled = direct(p) || sending;
  $('new-session').title = direct(p) ? 'Single journal project' : 'Start a new chat in ' + p.root;
  $('add').disabled = direct(p) && p.id === '.';
  $('heading').textContent = query ? 'Matches' : archived ? 'Archived chats' : 'Recent chats';
  $('archive').textContent = archived ? 'Recent' : 'Archived';
  $('projects').replaceChildren();
  $('sessions').replaceChildren();

  const projects = [...workspace.projects].sort((a, b) =>
    Number(!!prefs(b).pin) - Number(!!prefs(a).pin) || (prefs(b).visited || 0) - (prefs(a).visited || 0));

  const pinnedRows = [];
  const otherRows = [];

  for (const project of projects) {
    if (prefs(project).hidden && project !== p) continue;
    $('projects').append(row(project, null, '', project === p, () => select(project, prefs(project).last)));
    if (project !== p && !query) continue;
    for (const session of sorted(project)) {
      const pref = prefs(project, session);
      const info = [
        query ? label(project) : '',
        pref.state,
        session.modified ? new Date(session.modified * 1000).toLocaleDateString(undefined, {month: 'short', day: 'numeric'}) : ''
      ].filter(Boolean).join(' · ');
      if (query ? ![label(project, session), session.key, info].join(' ').toLowerCase().includes(query)
          : !!pref.archived !== archived) continue;
      const itemRow = row(project, session, info, project === p && s.key === session.key, () => select(project, session.key));
      if (!query && !archived && pref.pin) pinnedRows.push(itemRow);
      else otherRows.push(itemRow);
    }
  }

  if (pinnedRows.length) {
    $('sessions').append(element('div', 'Pinned', 'group-label'), ...pinnedRows);
    if (otherRows.length) $('sessions').append(element('div', 'Recent', 'group-label'), ...otherRows);
  } else {
    $('sessions').append(...otherRows);
  }

  if (!$('sessions').childElementCount) {
    $('sessions').append(element('small', query ? 'No matching chats' : archived ? 'No archived chats' : 'Your chats will appear here'));
  }
}

function toggleRailSection(id, button) {
  const section = $(id);
  const collapsed = button.getAttribute('aria-expanded') === 'true';
  button.setAttribute('aria-expanded', String(!collapsed));
  button.setAttribute('aria-label', `${collapsed ? 'Expand' : 'Collapse'} ${id === 'projects' ? 'projects' : 'recent chats'}`);
  section.hidden = collapsed;
}

$('projects-toggle').onclick = e => toggleRailSection('projects', e.currentTarget);
$('sessions-toggle').onclick = e => toggleRailSection('sessions', e.currentTarget);

$('search').oninput = rail;
$('search').onkeydown = e => {
  if (e.key === 'Enter' && $('search').value.trim()) {
    e.preventDefault();
    globalSearch($('search').value.trim());
  }
};
$('search-all').onclick = () => globalSearch($('search').value.trim());

async function globalSearch(initial = '') {
  openPanel('Search all transcripts', true);
  const form = element('form', null, 'line');
  const box = element('input');
  box.type = 'search';
  box.placeholder = 'Search across project journals…';
  box.value = initial;
  const go = element('button', 'Search');
  go.type = 'submit';
  const results = element('div');
  form.append(box, go);
  panel.append(form, results);
  async function runSearch(q) {
    results.replaceChildren();
    if (!q.trim()) {
      results.append(element('p', 'Enter a phrase to search recorded prompts, replies, and tool output.'));
      return;
    }
    results.append(element('p', 'Searching journals…'));
    try {
      const data = await api('search', {q: q.trim()});
      results.replaceChildren();
      if (!data.hits.length) {
        results.append(element('p', 'No matching transcript entries found.'));
        return;
      }
      if (data.truncated) results.append(element('p', 'Showing bounded first matches (' + data.hits.length + ').'));
      for (const hit of data.hits) {
        const card = element('div', null, 'card');
        card.append(
          element('div', hit.project_name + ' · ' + hit.title + ' · #' + hit.sequence + ' · ' + hit.role, 'meta'),
          element('p', hit.snippet),
          button('Open in conversation', () => {
            const proj = workspace.projects.find(item => item.id === hit.project);
            if (!proj) return;
            dialog.close();
            select(proj, hit.key, 'pushState', hit.sequence);
          })
        );
        results.append(card);
      }
    } catch (err) {
      results.replaceChildren(element('p', err.message));
    }
  }
  form.onsubmit = e => { e.preventDefault(); runSearch(box.value); };
  box.focus();
  if (initial.trim()) runSearch(initial);
}

$('archive').onclick = () => { archived = !archived; $('search').value = ''; rail(); };

function customize(p, s) {
  openSettings('profiles', s ? 'Chat settings' : 'Project settings');
  const pref = prefs(p, s);
  const name = element('input');
  name.type = 'text'; name.maxLength = 90; name.value = label(p, s);
  name.setAttribute('aria-label', 'Display name');
  let defaultModel, noteInput;
  function update(change) {
    persistPref(p, s, change);
    dialog.close();
    rail();
  }
  panel.append(
    element('p', s ? s.key : p.root),
    name,
    button('Rename', () => update({name: name.value.trim()})),
    button(pref.pin ? 'Unpin' : 'Pin', () => update({pin: !pref.pin}))
  );
  if (s) {
    panel.append(button(pref.archived ? 'Restore' : 'Archive', () => update({archived: !pref.archived})));
  } else {
    panel.append(element('h3', 'Project icon'));
    for (const icon of ['◇', '🟢', '🟣', '🔵', '🟠']) panel.append(button(icon, () => update({icon})));
    panel.append(element('h3', 'Project color'));
    for (const [labelText, color] of [['Default', ''], ['Teal', '#20c4ca'], ['Violet', '#b8b5ff'], ['Sky', '#80bfff'], ['Amber', '#ffcb77'], ['Rose', '#ffa7aa']]) {
      const btn = button(labelText, () => update({color}));
      if (color) {
        const dot = element('span', null, 'dot');
        dot.style.background = color;
        btn.prepend(dot);
      }
      panel.append(btn);
    }
    panel.append(element('h3', 'Project defaults'));
    defaultModel = element('input');
    defaultModel.type = 'text'; defaultModel.maxLength = 120;
    defaultModel.placeholder = 'provider/model (e.g. openai/gpt-5.4, gemini/gemini-2.5-pro, anthropic/claude-opus-5-6)';
    defaultModel.value = pref.default_model || '';
    const quickRow = element('div');
    if (modelsData?.providers) {
      for (const prov of modelsData.providers.filter(pr => pr.configured)) {
        for (const m of (prov.models || []).slice(0, 2)) {
          quickRow.append(button(prov.id + '/' + m.id, () => { defaultModel.value = prov.id + '/' + m.id; }));
        }
      }
    }
    noteInput = element('input');
    noteInput.type = 'text'; noteInput.maxLength = 240;
    noteInput.placeholder = 'Workspace note';
    noteInput.value = pref.note || '';
    panel.append(
      defaultModel,
      quickRow,
      noteInput,
      button('Save project settings', () => update({
        name: name.value.trim(),
        default_model: defaultModel.value.trim(),
        note: noteInput.value.trim()
      }))
    );
    if (p !== view.p || pref.hidden) panel.append(button(pref.hidden ? 'Show' : 'Hide', () => update({hidden: !pref.hidden})));
  }
  panel.append(element('p', 'Display preferences persist locally in Eve web state; journals stay untouched.'));
}

$('add').onclick = openCreateProject;
function openCreateProject() {
  openPanel('Create project');
  const name = element('input');
  name.type = 'text'; name.placeholder = 'Folder name'; name.maxLength = 80;
  const result = element('p');
  const create = button('Create folder', async () => {
    create.disabled = true;
    try {
      const {project} = await api('project', {}, name.value.trim());
      await load({project, session: 'new'}, 'pushState');
    } catch (err) { result.textContent = err.message; create.disabled = false; }
  });
  panel.append(element('p', 'Create a new folder under ' + workspace.root), name, create, result);
  name.focus();
}

const THEME_LABELS = {prism: 'Eve · Signal', dusk: 'Eve · Signal · Ink', sunset: 'Eve · Signal · Sunset', eclipse: 'Eclipse', orbit: 'Orbit', quiet: 'Quiet (no artwork)'};

function theme(value) {
  const normalized = Object.hasOwn(THEME_LABELS, value) ? value : 'eclipse';
  for (const style of Object.keys(THEME_LABELS)) document.body.classList.toggle(style, normalized === style);
  sessionStorage.setItem('eve.theme', normalized);
  signal.repaint();
}

/**
 * Eve's mark, drawn live. One loop paints two places: the start page, where
 * the line answers typing and the pointer, and the turn in flight, where its
 * height follows the text that is really arriving.
 *
 * It costs nothing at rest: the loop stops when neither place is on screen,
 * when the tab is hidden, and once the start page has been left alone. With
 * reduced motion each place gets a single still frame.
 */
const signal = (() => {
  const still = matchMedia('(prefers-reduced-motion: reduce)');
  const REST_MS = 30000, FRAME_MS = 30;
  const bumps = [];
  let frame = 0, last = 0, clock = 0, touched = performance.now();
  let pointer = null, lift = 0, energy = 0, mode = 'thinking', colours = null;

  const field = () => !dialog.open && $('stage').classList.contains('empty') && !document.body.classList.contains('quiet') ? $('signal-field') : null;
  const strip = () => $('live-turn').hidden ? null : document.querySelector('.live-wave');

  function fit(canvas) {
    const scale = Math.min(devicePixelRatio || 1, 2), w = canvas.clientWidth, h = canvas.clientHeight;
    if (canvas.width !== Math.round(w * scale) || canvas.height !== Math.round(h * scale)) {
      canvas.width = Math.round(w * scale);
      canvas.height = Math.round(h * scale);
    }
    const ctx = canvas.getContext('2d');
    ctx.setTransform(scale, 0, 0, scale, 0, 0);
    ctx.clearRect(0, 0, w, h);
    return {ctx, w, h};
  }
  function ink(ctx, w) {
    if (!colours) {
      const style = getComputedStyle(document.body);
      colours = ['--signal-a', '--signal-b', '--signal-c'].map(name => style.getPropertyValue(name).trim());
    }
    const gradient = ctx.createLinearGradient(0, 0, w, 0);
    colours.forEach((colour, i) => gradient.addColorStop([0, .42, 1][i], colour));
    return gradient;
  }
  function trace(ctx, w, step, y) {
    ctx.beginPath();
    for (let x = 0; x <= w + step; x += step) ctx.lineTo(x, y(x));
    ctx.stroke();
  }

  function drawField(canvas, now) {
    const {ctx, w, h} = fit(canvas);
    if (!w || !h) return;
    ctx.strokeStyle = ink(ctx, w);
    ctx.lineJoin = 'round';
    for (let layer = 3; layer >= 0; layer--) {
      ctx.globalAlpha = [.85, .3, .17, .09][layer];
      ctx.lineWidth = layer ? 1 : 1.75;
      const t = clock * (.5 - layer * .07) - layer * .55;
      trace(ctx, w, 5, x => {
        const u = x / 210;
        let y = Math.sin(u + t) * .5 + Math.sin(u * 2.3 - t * 1.4) * .26 + Math.sin(u * 4.9 + t * 2.1) * .1;
        for (const bump of bumps) {
          const age = (now - bump.at) / 1000;
          const away = Math.abs(x - bump.x) - age * 520;
          y += Math.exp(-away * away / 2600) * Math.exp(-age * 1.9) * bump.size;
        }
        if (pointer !== null) y += Math.exp(-((x - pointer) ** 2) / 16000) * lift * .8;
        // The mark climbs from left to right, and so does the line.
        return h * (.74 - .2 * x / w) + layer * 13 - y * h * .17;
      });
    }
    ctx.globalAlpha = 1;
  }

  function drawStrip(canvas) {
    const {ctx, w, h} = fit(canvas);
    if (!w || !h) return;
    ctx.strokeStyle = ink(ctx, w);
    ctx.lineJoin = 'round';
    const beat = mode === 'running';
    for (const echo of [1, 0]) {
      ctx.globalAlpha = echo ? .28 : .95;
      ctx.lineWidth = echo ? 1 : 1.5;
      const t = clock * (beat ? 1 : 2.4) - echo * .35;
      trace(ctx, w, 2, x => {
        let y;
        if (beat) {
          // One sharp beat every 150px, travelling right.
          const at = ((x - t * 90) % 150 + 150) % 150 - 75;
          y = Math.exp(-at * at / 26) - .55 * Math.exp(-((at - 9) ** 2) / 22);
        } else {
          y = (Math.sin(x / 19 - t * 1.5) * .6 + Math.sin(x / 7.5 - t * 2.6) * .4 * energy) * (.24 + energy * .76);
        }
        return h / 2 - y * (h / 2 - 2) * Math.min(1, x / 24, (w - x) / 24);
      });
    }
    ctx.globalAlpha = 1;
  }

  function paint(now) {
    const a = field(), b = strip();
    if (a) drawField(a, now);
    if (b) drawStrip(b);
    return {a, b};
  }
  function tick(now) {
    frame = 0;
    if (document.hidden || still.matches) return;
    if (now - last >= FRAME_MS) {
      const dt = Math.min(.1, (now - last) / 1000);
      last = now;
      clock += dt;
      energy *= Math.exp(-dt * .8);
      lift += ((pointer === null ? 0 : 1) - lift) * Math.min(1, dt * 5);
      while (bumps.length && now - bumps[0].at > 3000) bumps.shift();
      const {a, b} = paint(now);
      if (!b && (!a || now - touched > REST_MS)) return;
    }
    frame = requestAnimationFrame(tick);
  }
  function wake() {
    if (frame || document.hidden) return;
    if (still.matches) { paint(performance.now()); return; }
    last = performance.now();
    frame = requestAnimationFrame(tick);
  }
  const touch = () => { touched = performance.now(); wake(); };

  document.addEventListener('visibilitychange', wake);
  dialog.addEventListener('close', () => touch());
  still.addEventListener('change', wake);
  addEventListener('resize', touch);
  $('stage').addEventListener('pointermove', event => {
    if (!field() || event.pointerType === 'touch') return;
    pointer = event.clientX - $('stage').getBoundingClientRect().left;
    touch();
  });
  $('stage').addEventListener('pointerleave', () => { pointer = null; });

  return {
    still: () => still.matches,
    moving: () => frame !== 0,
    wake: touch,
    repaint() { colours = null; touch(); },
    /** A keystroke, or a message leaving: a ripple out from the composer. */
    bump(size = .55) {
      if (!field()) return;
      const w = $('signal-field').clientWidth;
      bumps.push({at: performance.now(), x: w * (.3 + .4 * Math.min(1, input.value.length / 90)), size});
      if (bumps.length > 8) bumps.shift();
      touch();
    },
    /** What the run is doing, and how much text just arrived. */
    run(next, arrived = 0) {
      mode = next;
      if (arrived > 0) energy = Math.min(1, energy + .25 + arrived / 160);
      wake();
    }
  };
})();
theme(sessionStorage.getItem('eve.theme') || 'prism');

async function mutateProfiles(payload) {
  const updated = await api('profiles', {}, JSON.stringify(payload));
  workspace.profiles = updated;
  theme(activeProfile()?.theme || 'eclipse');
  if (view) {
    if (view.s.key === 'new') modelsData = null;
    rail();
    controls();
    if (view.s.key === 'new') await refreshModels(view);
  }
  return updated;
}

const offeredSetup = new Set();

/**
 * Offer the tool-mode wizard — once, and only when it can matter.
 *
 * A tool mode is a decision about a working chat; a provider is what
 * makes a chat work at all. So with no model configured the first-run
 * card owns the screen, and the wizard waits for the model list to
 * arrive (this runs again from the model refresh) rather than asking
 * how to gate tools for a chat that cannot run.
 */
function maybeOfferSetup() {
  const profile = activeProfile();
  if (view?.s.key !== 'new' || workspace.demo || !profile) return;
  if (profile.setup_complete || offeredSetup.has(profile.id)) return;
  if (!resolvedActiveModel(view).configured) return;
  // An explicit policy is a decision already made; the wizard exists to
  // ask for one, so it must not interrupt a chat that has one.
  if (sessionPolicy(view) !== 'allow-explicit') return;
  // Never steal the screen from a running turn or an open dialog.
  if (dialog.open || isRunning(view)) return;
  offeredSetup.add(profile.id);
  openSetupWizard();
}
function openSetupWizard() {
  const profile = activeProfile();
  if (!profile) return;
  openPanel('Choose a tool mode', 'setup');
  const intro = element('p', 'Set permissions for new chats in the ' + profile.name + ' profile. Existing chats keep their settings.', 'meta');
  const cards = element('div', null, 'setup-options');
  const result = element('p', '', 'setup-result');
  result.setAttribute('role', 'status');
  for (const [value, label, copy] of [
    ['allow-explicit', 'Power user · YOLO', 'Run allowed tools immediately, including shell commands and file edits.'],
    ['ask', 'Ask before running', 'Review each tool request and approve or decline it.'],
    ['deny', 'Chat only · Deny', 'Block tool calls. You can still send messages to your model.']
  ]) {
    const option = element('label', null, 'setup-option');
    const radio = element('input');
    radio.type = 'radio';
    radio.name = 'tool-mode';
    radio.value = value;
    radio.checked = normalizePolicy(profile.approval_policy) === value;
    option.append(radio, element('strong', label), element('span', copy));
    cards.append(option);
  }
  const saveMode = button('Save mode', async () => {
    const value = cards.querySelector(':checked').value;
    saveMode.disabled = true;
    for (const radio of cards.querySelectorAll('input')) radio.disabled = true;
    result.textContent = 'Saving…';
    try {
      await mutateProfiles({op:'update', id:profile.id, approval_policy:value});
      if (activeProfile()?.id === profile.id) {
        for (const project of workspace.projects) sessionStorage.removeItem(pendingPolicyKey(project));
        controls();
      }
      if (cards.isConnected) dialog.close();
    } catch (err) {
      result.textContent = err.message;
      saveMode.disabled = false;
      for (const radio of cards.querySelectorAll('input')) radio.disabled = false;
    }
  });
  saveMode.id = 'save-mode';
  panel.append(intro, cards,
    element('p', 'Tools run with your account permissions and can change files outside this project. These modes do not sandbox commands.', 'meta'),
    result, saveMode);
  cards.querySelector(':checked').focus({preventScroll:true});
}

const PROFILE_COLORS = [
  ['Teal', '#14b8c4'],
  ['Blue', '#3b82f6'],
  ['Violet', '#8b5cf6'],
  ['Emerald', '#10b981'],
  ['Amber', '#f59e0b'],
  ['Rose', '#f43f5e'],
  ['Slate', '#9ca3af']
];

$('choose-art').onclick = () => {
  openPanel('Welcome artwork');
  const choices = element('div', null, 'art-options');
  const message = element('p', 'Choose artwork for this profile. Your model and permissions stay the same.', 'meta');
  panel.append(message, choices);
  for (const [name, title] of Object.entries(THEME_LABELS)) {
    const option = button(title, async () => {
      const profile = activeProfile();
      if (!profile) return;
      for (const item of choices.children) item.disabled = true;
      try {
        await mutateProfiles({op:'update', id:profile.id, theme:name});
        if (choices.isConnected) dialog.close();
      } catch (err) {
        message.textContent = err.message;
        for (const item of choices.children) item.disabled = false;
      }
    });
    option.dataset.theme = name;
    option.setAttribute('aria-pressed',String(activeProfile()?.theme === name));
    choices.append(option);
  }
};

/**
 * What git says about this folder, from the same read the Changes view
 * uses: `{branch, files}`, or null where there is no repository.
 */
function readStatus(text) {
  const lines = text.split('\n\nX = staged')[0].split('\nX = staged')[0].split('\n').filter(Boolean);
  if (!lines[0]?.startsWith('## ')) return null;
  const head = lines[0].slice(3).replace(/^No commits yet on /, '');
  return {
    born: !lines[0].startsWith('## No commits yet'),
    branch: head.startsWith('HEAD (') ? 'detached HEAD' : head.split('...')[0],
    // Eve's own journals are not the user's work.
    files: lines.slice(1).map(line => line.slice(3).split(' -> ').pop().replace(/^"|"$/g, ''))
      .filter(name => !name.startsWith('.eve-chat'))
  };
}

const STARTER_ICONS = {
  explore: 'M2 5H8L10 7H18V16H2ZM2 9H18',
  review: 'M6 4V16M3 7L6 4L9 7M14 16V4M11 13L14 16L17 13',
  run: 'M5 3L16 10L5 17Z',
  bug: 'M13 8A5 5 0 1 1 3 8A5 5 0 1 1 13 8M12 12L17 17',
  resume: 'M3 10H17M11 4L17 10L11 16'
};

/** First messages that fit the folder: unfinished work when there is any. */
function starters(git) {
  const n = git?.files.length;
  const bug = ['bug', 'Track down a bug', 'Help me diagnose this issue:\n'];
  const tests = ['run', 'Run the tests and explain failures', 'Find how this project runs its tests, run them, and explain any failures.'];
  if (n) return [
    ['review', n === 1 ? 'Review ' + git.files[0].split('/').pop() : `Review ${n} changed files`, 'Review my uncommitted changes for bugs and missing tests.'],
    ['resume', 'Pick up where I left off', 'Read my uncommitted changes, work out what I was in the middle of, and list what is left to finish.'],
    tests, bug
  ];
  return [
    ...(git?.born ? [['review', 'Review the last commit', 'Review the most recent commit for bugs and missing tests.']] : []),
    ['explore', 'Explain this project', 'Explain the structure of this project, how the main parts fit together, and where to start.'],
    tests, bug
  ];
}

function renderStart(v) {
  const git = v.git;
  $('welcome-project').textContent = label(v.p);
  $('welcome-note').textContent = [git?.branch,
    git && (git.files.length ? git.files.length + (git.files.length === 1 ? ' file changed' : ' files changed') : 'no uncommitted changes'),
    v.p.root].filter(Boolean).join('  ·  ');
  $('welcome-note').title = v.p.root;
  $('suggestions').replaceChildren(element('h3', 'Start with'));
  for (const [icon, name, prompt] of starters(git)) {
    const item = button(null, () => insert(prompt));
    item.append(svgEl('0 0 20 20', 15, 15, [{d: STARTER_ICONS[icon], fill: 'none', stroke: 'currentColor', 'stroke-width': 1.5}]), element('span', name));
    $('suggestions').append(item);
  }
}

/** Draw the start page at once, then again when git has answered. */
async function openStart(v) {
  renderStart(v);
  try {
    const data = await api('changes', {project: v.p.id, view: 'status'});
    if (view !== v) return;
    v.git = readStatus(data.text);
    renderStart(v);
  } catch { /* Not a repository, or git is missing: the general starters stand. */ }
}
$('welcome-project').onclick = () => openHub();

/** The last few chats here, so a new chat is not the only way forward. */
function renderContinue(v) {
  const box = $('continue');
  const chats = v.s.key === 'new' && !input.value
    ? [...v.p.sessions].filter(s => !prefs(v.p, s).archived).sort((a, b) => b.modified - a.modified).slice(0, 4) : [];
  box.hidden = !chats.length;
  const key = JSON.stringify([v.p.id, chats.map(s => [s.key, s.id, label(v.p, s)])]);
  if (box.dataset.shown === key) return;
  box.dataset.shown = key;
  box.replaceChildren(element('h3', 'Continue'));
  for (const s of chats) {
    const item = button(null, () => { if (!sending) select(v.p, s.key); });
    item.append(element('span', label(v.p, s)), element('small', new Date(s.modified * 1000).toLocaleDateString(undefined, {month: 'short', day: 'numeric'})));
    box.append(item);
  }
}

function openProfilesAndSettings() {
  openSettings('profiles', 'General');
  panel.append(element('h3', 'Alerts'), alertSettings());
  const data = workspace?.profiles || {active_id: 'default', items: []};
  const prof = activeProfile() || data.items[0];
  panel.append(element('h3', 'Profiles'));
  const grid = element('div', null, 'profile-grid');
  const drawGrid = () => {
  grid.replaceChildren();
  for (const item of (workspace?.profiles || data).items) {
    const isActive = prof && item.id === prof.id;
    const card = element('div', null, isActive ? 'profile-card active' : 'profile-card');
    if (isActive && item.accent) card.style.borderLeftColor = item.accent;
    const head = element('div', null, 'profile-card-head');
    const badge = element('span', (item.name.trim()[0] || 'E').toUpperCase(), 'profile-card-badge');
    if (item.accent) {
      badge.style.borderColor = item.accent;
      badge.style.color = item.accent;
      badge.style.background = item.accent + '22';
    }
    head.append(badge, element('b', item.name));
    const pMeta = policyMeta(item.approval_policy);
    const metaText = [
      THEME_LABELS[item.theme] || 'Eclipse',
      pMeta.shortLabel,
      item.default_model || 'Default model'
    ].join(' · ');
    const action = button(isActive ? 'Active' : 'Switch', async () => {
      if (isActive) return;
      action.disabled = true;
      try {
        await mutateProfiles({op: 'select', id: item.id});
        openProfilesAndSettings();
      } catch (err) {
        statusLine.textContent = err.message;
        action.disabled = false;
      }
    });
    action.disabled = isActive;
    card.append(head, element('div', metaText, 'profile-card-meta'), action);
    grid.append(card);
  }
  };
  drawGrid();
  panel.append(grid);

  const createRow = element('div', null, 'line');
  const newName = element('input');
  newName.type = 'text';
  newName.placeholder = 'New profile name…';
  newName.maxLength = 60;
  const statusLine = element('small', '');
  const createBtn = button('＋ New profile', async () => {
    const name = newName.value.trim();
    if (!name) {
      statusLine.textContent = 'Enter a profile name first.';
      newName.focus();
      return;
    }
    createBtn.disabled = true;
    try {
      await mutateProfiles({op: 'create', name});
      openProfilesAndSettings();
    } catch (err) {
      statusLine.textContent = err.message;
      createBtn.disabled = false;
    }
  });
  createRow.append(newName, createBtn);
  panel.append(createRow, statusLine);

  if (prof) {
    panel.append(element('h3', 'Active profile settings'));
    const form = element('div', null, 'profile-form');

    const labelled = (row, control) => {
      const caption = row.querySelector('label');
      control.id = 'profile-' + caption.textContent.toLowerCase().replaceAll(' ', '-');
      caption.htmlFor = control.id;
      row.append(control);
    };
    const nameRow = element('div', null, 'profile-row');
    nameRow.append(element('label', 'Profile name'));
    const nameInput = element('input');
    nameInput.type = 'text';
    nameInput.maxLength = 60;
    nameInput.value = prof.name;
    labelled(nameRow, nameInput);

    let chosenAccent = prof.accent || '#14b8c4';
    const accentRow = element('div', null, 'profile-row');
    accentRow.append(element('span', 'Avatar accent', 'profile-caption'));
    const swatches = element('div', null, 'profile-swatches');
    swatches.setAttribute('role', 'group');
    swatches.setAttribute('aria-label', 'Avatar accent');
    for (const [labelName, hex] of PROFILE_COLORS) {
      const sw = button('', () => {
        chosenAccent = hex;
        for (const el of swatches.children) el.classList.toggle('active', el === sw);
      }, labelName + ' accent');
      sw.type = 'button';
      sw.className = 'profile-swatch' + (chosenAccent.toLowerCase() === hex ? ' active' : '');
      sw.style.background = hex;
      swatches.append(sw);
    }
    accentRow.append(swatches);

    const artRow = element('div', null, 'profile-row');
    artRow.append(element('label', 'Welcome artwork'));
    const artSelect = element('select');
    for (const [val, text] of Object.entries(THEME_LABELS)) {
      const opt = element('option', text);
      opt.value = val;
      if ((prof.theme || 'eclipse') === val) opt.selected = true;
      artSelect.append(opt);
    }
    labelled(artRow, artSelect);

    const policyRow = element('div', null, 'profile-row');
    policyRow.append(element('label', 'Tool policy'));
    const policySelect = element('select');
    for (const [val, text] of [['allow-explicit', 'YOLO (allow cataloged tools)'], ['ask', 'Ask (confirm before running)'], ['deny', 'Deny (tools disabled)']]) {
      const opt = element('option', text);
      opt.value = val;
      if (normalizePolicy(prof.approval_policy) === val) opt.selected = true;
      policySelect.append(opt);
    }
    labelled(policyRow, policySelect);

    const modelRow = element('div', null, 'profile-row');
    modelRow.append(element('label', 'Preferred model'));
    const modelInput = element('input');
    modelInput.type = 'text';
    modelInput.placeholder = 'provider/model (optional)';
    modelInput.value = prof.default_model || '';
    const known = element('datalist');
    known.id = 'known-models';
    for (const pr of modelsData?.providers || []) if (pr.configured) {
      for (const m of pr.models) known.append(new Option(m.label || m.id, pr.id + '/' + m.id));
    }
    modelInput.setAttribute('list', known.id);
    modelRow.append(known);
    labelled(modelRow, modelInput);

    const formMsg = element('small', '');
    const actions = element('div', null, 'line');
    // Each control saves itself, in order, so a slow save cannot land on
    // top of a later one. A refused value stays put beside the reason.
    formMsg.setAttribute('role', 'status');
    let saves = Promise.resolve();
    const keep = change => saves = saves.then(async () => {
      formMsg.textContent = 'Saving…';
      try {
        await mutateProfiles({op: 'update', id: prof.id, ...change});
        formMsg.textContent = 'Saved';
        drawGrid();
      } catch (err) {
        formMsg.textContent = err.message + ' Not saved.';
      }
    });
    nameInput.onchange = () => keep({name: nameInput.value.trim()});
    artSelect.onchange = () => keep({theme: artSelect.value});
    policySelect.onchange = () => keep({approval_policy: policySelect.value});
    modelInput.onchange = () => keep({default_model: modelInput.value.trim()});
    swatches.addEventListener('click', e => { if (e.target !== swatches) keep({accent: chosenAccent}); });

    if (data.items.length > 1 && prof.id !== 'default') {
      const delBtn = button('Delete profile', async () => {
        delBtn.disabled = true;
        try {
          await mutateProfiles({op: 'delete', id: prof.id});
          openProfilesAndSettings();
        } catch (err) {
          formMsg.textContent = err.message;
          delBtn.disabled = false;
        }
      });
      actions.append(delBtn);
    }

    form.append(nameRow, accentRow, artRow, policyRow, modelRow,
      element('small', 'Tool policy and preferred model apply to new chats. Changes save as you make them.'), formMsg);
    if (actions.childElementCount) form.append(actions);
    panel.append(form);
  }

}

/** Which models Eve can reach, and the one place their keys are managed. */
async function openProviders() {
  openSettings('providers', 'Models & providers');
  const v = view;
  const here = () => view === v && dialog.open && $('providers').hasAttribute('aria-current');
  if (!modelsData) {
    panel.append(element('p', 'Loading providers…'));
    await refreshModels(v);
    if (!here()) return;
    panel.replaceChildren();
  }
  const active = resolvedActiveModel(v);
  const now = element('div', null, 'setting-row');
  const text = element('div');
  text.append(element('b', active.configured ? active.label : 'No model chosen'),
    element('small', v.s.key === 'new' ? 'Used by your next chat' : 'Used by this chat'));
  now.append(text, button('Browse models', () => openModelPicker()));
  panel.append(now);
  const section = (title, list, empty) => {
    panel.append(element('h3', title));
    if (!list.length) panel.append(element('p', empty));
    for (const pr of list) {
      const row = element('div', null, 'setting-row');
      const about = element('div');
      const count = pr.models?.length || 0;
      about.append(element('b', pr.display_name), element('small', pr.configured
        ? (pr.auth_source === 'external' && pr.shared_in_use ? pr.shared_in_use + ' login' : authPostureLabel(pr.auth_source).text) + (count ? ' · ' + count + (count === 1 ? ' model' : ' models') : '')
        : pr.auth_source === 'expired' || pr.auth_source === 'error' ? pr.status_note || authPostureLabel(pr.auth_source).text
        : pr.keyless_supported ? 'Runs on this computer' : pr.shared_from.length ? 'Signed in with ' + pr.shared_from.join(' and ') + ' · not used by Eve' : 'Needs an API key'));
      row.append(element('span', providerInitial(pr), 'provider-mark'), about);
      if (!pr.configured || pr.file_stored) row.append(button(pr.configured ? 'Manage' : 'Connect', () => openConnect(pr.id), (pr.configured ? 'Manage ' : 'Connect ') + pr.display_name));
      if (pr.auth_source === 'external' && pr.shared_in_use) {
        const stop = button('Stop using', async () => {
          stop.disabled = true;
          try {
            await api('provider', {}, JSON.stringify({op: 'unshare', provider: pr.id}));
            await refreshModels(v);
            rail();
            if (here()) openProviders();
          } catch (err) { stop.disabled = false; about.querySelector('small').textContent = err.message; }
        }, 'Stop using the ' + pr.shared_in_use + ' login for ' + pr.display_name);
        row.append(stop);
      }
      panel.append(row);
    }
  };
  const providers = modelsData?.providers || [];
  section('Connected', providers.filter(pr => pr.configured), 'Nothing connected yet. Pick one below to start.');
  section('Available', providers.filter(pr => !pr.configured), 'Every provider Eve knows is connected.');
}
$('providers').onclick = openProviders;

$('profiles').onclick = $('settings').onclick = $('open-settings').onclick = openProfilesAndSettings;

function insert(text) {
  if (bytes(input.value + text) > PROMPT_LIMIT) {
    fail('Message exceeds ' + LIMIT_TEXT + '. Shorten the text first.');
    return false;
  }
  input.setRangeText(text, input.selectionStart, input.selectionEnd, 'end');
  input.dispatchEvent(new Event('input'));
  if (dialog.open) dialog.close();
  input.focus();
  return true;
}

async function attachTextFile(file) {
  const origin = view;
  if (!file || !origin || input.disabled) return;
  try {
    if (file.size > PROMPT_LIMIT) throw new Error('Choose a text file under 32 KiB (' + LIMIT_TEXT + ').');
    const text = new TextDecoder('utf-8', {fatal: true}).decode(await file.arrayBuffer());
    if (text.includes('\0')) throw new Error('Binary files are not supported. Choose a plain UTF-8 text file.');
    if (origin === view) insert('\nFile ' + file.name + '\n' + text + '\n');
  } catch (err) {
    if (origin === view) fail(err.message, () => $('file').click());
  }
}

// Images. A pasted picture is saved in the project and the message mentions
// it, so the text stays the one record of what will be sent: the thumbnails
// are drawn from the mentions, and removing one removes the other.
const IMAGE_LIMIT = 8 << 20;
const IMAGE_MENTION = /(^|\s)@(\.eve-images\/[\w.]+)/g;
const withoutImages = text => text.replace(IMAGE_MENTION, '').trim();
const pictures = new Map();
let picturesShown = '';

function drawPicture(bitmap, width, height) {
  const canvas = element('canvas');
  const scale = Math.min(1, width / bitmap.width, height / bitmap.height);
  const ratio = Math.min(devicePixelRatio || 1, 1 / scale);
  canvas.width = Math.max(1, Math.round(bitmap.width * scale * ratio));
  canvas.height = Math.max(1, Math.round(bitmap.height * scale * ratio));
  canvas.style.width = Math.max(1, Math.round(bitmap.width * scale)) + 'px';
  canvas.getContext('2d').drawImage(bitmap, 0, 0, canvas.width, canvas.height);
  return canvas;
}

function showPictures() {
  const paths = [...new Set([...input.value.matchAll(IMAGE_MENTION)].map(match => match[2]))];
  const key = paths.join('\n');
  if (key === picturesShown) return;
  picturesShown = key;
  $('pictures').hidden = !paths.length;
  $('pictures').replaceChildren(...paths.map((path, index) => {
    const card = element('div', null, 'picture');
    const bitmap = pictures.get(path);
    card.append(bitmap ? drawPicture(bitmap, 96, 56) : element('span', 'Image ' + (index + 1)));
    card.append(button('×', () => {
      input.value = input.value.replace(IMAGE_MENTION, (all, before, found) => found === path ? '' : all);
      input.dispatchEvent(new Event('input'));
      input.focus();
    }, 'Remove image ' + (index + 1)));
    return card;
  }));
}

async function attachImage(file) {
  const origin = view;
  if (!origin || input.disabled) return;
  try {
    if (file.size > IMAGE_LIMIT) throw new Error('Choose an image under 8 MB.');
    const bitmap = await createImageBitmap(file).catch(() => { throw new Error('That image could not be read.'); });
    const {path} = await api('image', {project: origin.p.id}, file);
    pictures.set(path, bitmap);
    if (origin !== view) return;
    // It goes on a line of its own at the end, and typing carries on where it was.
    if (!input.value.includes('@' + path)) {
      const {selectionStart, selectionEnd} = input;
      input.setSelectionRange(input.value.length, input.value.length);
      const added = insert('\n@' + path);
      input.setSelectionRange(selectionStart, selectionEnd);
      if (!added) return;
    }
    const {info, model} = resolvedActiveModel(origin);
    if (info && !info.image_input) notice((info.label || model) + ' cannot see images. Pick a model marked Vision before sending.');
  } catch (err) {
    if (origin === view) fail(err.message);
  }
}

async function attachFiles(files) {
  for (const file of files) await (file.type.startsWith('image/') && file.type !== 'image/svg+xml' ? attachImage(file) : attachTextFile(file));
}

input.addEventListener('paste', e => {
  const images = [...e.clipboardData?.files || []].filter(file => file.type.startsWith('image/'));
  // Copying from a document can bring its picture along with the words.
  if (!images.length || e.clipboardData.getData('text/plain')) return;
  e.preventDefault();
  attachFiles(images);
});

$('attach').onclick = () => { toggleMoreMenu(false); $('file').click(); };
$('file').onchange = async () => {
  const files = [...$('file').files];
  $('file').value = '';
  await attachFiles(files);
};

$('composer').addEventListener('dragenter', e => {
  if (e.dataTransfer?.types?.includes('Files')) {
    e.preventDefault();
    $('composer').classList.add('drag-over');
  }
});
$('composer').addEventListener('dragover', e => {
  if (e.dataTransfer?.types?.includes('Files')) {
    e.preventDefault();
    $('composer').classList.add('drag-over');
  }
});
$('composer').addEventListener('dragleave', e => {
  if (!$('composer').contains(e.relatedTarget)) $('composer').classList.remove('drag-over');
});
$('composer').addEventListener('drop', async e => {
  $('composer').classList.remove('drag-over');
  const files = [...e.dataTransfer?.files || []];
  if (!files.length) return;
  e.preventDefault();
  await attachFiles(files);
});

/** Every project here, including hidden ones, and the way to add another. */
function projectList() {
  panel.append(element('h3', 'Projects'), element('p', workspace.root));
  if (!direct(view.p) || view.p.id !== '.') panel.append(button('＋ New project', openCreateProject));
  const recents = [...workspace.projects].sort((a, b) => (prefs(b).visited || 0) - (prefs(a).visited || 0));
  for (const p of recents) {
    const pPref = prefs(p);
    const card = element('div', null, 'line');
    const titleBtn = button((pPref.icon || '◇') + ' ' + label(p) + (pPref.hidden ? ' · hidden' : ''), () => customize(p));
    card.append(titleBtn);
    if (pPref.hidden) card.append(button('Show', () => { persistPref(p, null, {hidden: false}); dialog.close(); rail(); }));
    panel.append(card);
  }
}

async function openProjectFile(p, filename) {
  try {
    const data = await api('file', {project: p.id, name: filename});
    if (!dialog.open || !$('context').hasAttribute('aria-current') || !dialog.classList.contains('settings-page')) return;
    openSettings('context', data.name + ' · Source file');
    panel.append(button('← Project context', context));
    if (data.truncated) panel.append(element('p', 'Preview limited to the first 16,384 bytes.'));
    panel.append(
      copy(data.text),
      button('Insert in draft', () => insert('\nFile ' + data.name + '\n' + data.text.slice(0, 4000) + '\n')),
      codeBlock(data.text, data.name.endsWith('.md') ? 'markdown' : 'text')
    );
  } catch (err) {
    fail(err.message, () => context());
  }
}

async function context() {
  const {p, s} = view;
  openSettings('context', 'Project');
  const active = resolvedActiveModel(view);
  const summary = element('div');
  summary.append(
    element('h3', label(p)),
    element('code', p.root),
    element('p', 'Eve runs locally with your account permissions. Tools and plugins may read or change files outside this folder. Prompts and inserted text can reach the configured provider.'),
    element('h3', 'Runtime & trust'),
    element('p', active.label + ' · Tool policy: ' + policyMeta(sessionPolicy(view)).fullLabel + ' · Trust: ' + (p.trust || 'undecided'))
  );
  if (prefs(p).note) summary.append(element('p', 'Note: ' + prefs(p).note));
  panel.append(summary);

  const dynamic = element('div');
  dynamic.append(element('p', 'Loading project sources…'));
  panel.append(dynamic);
  try {
    const data = await api('sources', {project: p.id});
    dynamic.replaceChildren();
    dynamic.append(element('h3', 'Instruction files'));
    if (!data.instructions.length) dynamic.append(element('p', data.trust === 'never' ? 'Foreign instructions skipped (trust: never).' : 'None listed'));
    for (const instr of data.instructions) {
      const box = element('details');
      box.append(
        element('summary', instr.name + (instr.truncated ? ' (truncated)' : '')),
        element('div', 'Source: ' + instr.provenance, 'meta'),
        element('pre', instr.text),
        button('Insert in draft', () => insert('\n' + instr.name + '\n' + instr.text.slice(0, 2000) + '\n'))
      );
      dynamic.append(box);
    }

    dynamic.append(element('h3', 'Saved summaries & excerpts'));
    if (!data.saved.length) dynamic.append(element('p', 'Use "Save excerpt" on any reply to build reusable project context.'));
    for (const item of data.saved) {
      const box = element('details');
      box.append(
        element('summary', item.source),
        element('div', 'Provenance: ' + item.source + (item.session ? ' · session ' + item.session : ''), 'meta'),
        element('pre', item.text),
        button('Insert in draft', () => insert('\n' + item.source + '\n' + item.text + '\n')),
        !direct(p) ? button('New chat from source', () => {
          if (sending) return;
          select(p, 'new');
          insert('Context from ' + item.source + '\n' + item.text.slice(0, 1800) + '\n\n');
        }) : '',
        button('Remove', async () => {
          await api('sources', {project: p.id}, JSON.stringify({op: 'remove', id: item.id}));
          context();
        })
      );
      dynamic.append(box);
    }

    dynamic.append(element('h3', 'Project memory'));
    if (data.trust === 'never') {
      dynamic.append(element('p', 'Memory disabled while project trust is set to never.'));
    } else {
      const memForm = element('form', null, 'line');
      const memInput = element('input');
      memInput.type = 'text'; memInput.maxLength = 500;
      memInput.placeholder = 'Remember a durable project fact…';
      const memSave = element('button', 'Remember');
      memSave.type = 'submit';
      memForm.append(memInput, memSave);
      memForm.onsubmit = async e => {
        e.preventDefault();
        if (!memInput.value.trim()) return;
        memSave.disabled = true;
        try {
          await api('sources', {project: p.id}, JSON.stringify({op: 'remember', text: memInput.value.trim()}));
          context();
        } catch (err) {
          fail(err.message);
          memSave.disabled = false;
        }
      };
      dynamic.append(memForm);
      if (!data.memory.length) dynamic.append(element('p', 'No saved project memory facts yet.'));
      for (const fact of data.memory) {
        const card = element('div', null, 'card');
        card.append(
          element('div', 'Fact #' + fact.seq, 'meta'),
          element('p', fact.text),
          button('Insert in draft', () => insert('\nMemory #' + fact.seq + ': ' + fact.text + '\n'))
        );
        dynamic.append(card);
      }
    }

    const files = Array.isArray(data.files) ? data.files : p.files;
    p.files = files;
    dynamic.append(element('h3', 'Source files · up to 60'));
    if (!files.length) dynamic.append(element('p', 'No top-level files discovered.'));
    for (const file of files) {
      dynamic.append(button(file, () => openProjectFile(p, file), 'Open ' + file));
    }
  } catch (err) {
    dynamic.replaceChildren(element('p', err.message));
  }
  if (dynamic.isConnected) projectList();
  dynamic.append(button('Refresh workspace', () => load(history.state)));
}
$('context').onclick = () => { toggleMoreMenu(false); context(); };

function authPostureLabel(authSource) {
  switch (authSource) {
    case 'api_key': return {text: 'API key', cls: 'pill ok'};
    case 'oauth': return {text: 'OAuth', cls: 'pill ok'};
    case 'keyless': return {text: 'Keyless', cls: 'pill ok'};
    case 'external': return {text: 'External auth', cls: 'pill ok'};
    case 'expired': return {text: 'Expired token', cls: 'pill off'};
    case 'error': return {text: 'Config error', cls: 'pill off'};
    default: return {text: 'Needs login', cls: 'pill warn'};
  }
}

async function openModelPicker(initialOptions) {
  const originView = view;
  const pickerOpts = (initialOptions && typeof initialOptions === 'object' && !('target' in initialOptions))
    ? initialOptions
    : {};
  const pickerTitle = 'All models';
  openPanel(pickerTitle, 'palette');

  const topBar = element('div', null, 'picker-top');
  const searchRow = element('div', null, 'picker-search-row');
  const filterInput = element('input', null, 'model-filter');
  filterInput.type = 'search';
  filterInput.placeholder = 'Search providers and models…';
  filterInput.setAttribute('aria-label', 'Filter providers or models');
  const activePill = element('span', null, 'picker-active-pill');
  searchRow.append(filterInput, activePill);

  const pickerNotice = element('div', null, 'truth-banner');
  pickerNotice.hidden = true;
  topBar.append(searchRow, pickerNotice);

  const shell = element('div', null, 'picker-shell');
  const railPane = element('div', null, 'picker-rail');
  const mainPane = element('div', null, 'picker-main');
  shell.append(railPane, mainPane);

  const footer = element('div', null, 'picker-footer');
  const saveDefaultRow = element('label', null, 'check-row');
  const saveDefaultCheck = element('input');
  saveDefaultCheck.type = 'checkbox';
  saveDefaultRow.append(saveDefaultCheck, element('span', 'Also save as project default'));
  const expandedProviders = new Set();
  const favoritesOnly = Symbol('favorites');
  const profile = activeProfile();
  const favorites = new Set(profile?.favorites);
  const saving = new Set();
  const modelKey = (provider, model) => provider.id + '/' + model.id;
  const favoriteCount = element('span', '', 'picker-rail-count');
  const favoriteTab = button('', () => {
    selectedProvider = favoritesOnly;
    renderPickerBody();
    favoriteTab.focus();
  });
  favoriteTab.append(element('span', '★  Favorites', 'favorite-label'), favoriteCount);

  function starButton(provider, model) {
    const key = modelKey(provider, model);
    const star = button('', async () => {
      if (saving.has(key)) return;
      const enabled = !favorites.has(key);
      saving.add(key);
      star.disabled = true;
      try {
        const updated = await api('profiles', {}, JSON.stringify({
          op:'favorite', id:profile.id, model:key, enabled
        }));
        const saved = updated.items.find(p => p.id === profile.id);
        profile.favorites = saved.favorites;
        if (enabled) favorites.add(key);
        else favorites.delete(key);
        favoriteCount.textContent = favorites.size;
        if (selectedProvider === favoritesOnly && !enabled) {
          renderPickerBody();
          (mainPane.querySelector('.model-star') || favoriteTab).focus({preventScroll:true});
        }
      } catch (err) {
        showPickerNotice(err.message);
      } finally {
        saving.delete(key);
        for (const btn of mainPane.querySelectorAll('.model-star')) {
          if (btn.dataset.key === key) updateStar(btn);
        }
      }
    });
    function updateStar(btn) {
      const on = favorites.has(key);
      btn.disabled = saving.has(key);
      btn.textContent = on ? '★' : '☆';
      btn.title = (on ? 'Remove from favorites' : 'Add to favorites') + ' · ' + key;
      btn.setAttribute('aria-label', 'Favorite ' + key);
      btn.setAttribute('aria-pressed', String(on));
    }
    star.className = 'model-star';
    star.dataset.key = key;
    updateStar(star);
    return star;
  }
  let selectedProvider = typeof pickerOpts.provider === 'string' && pickerOpts.provider ? pickerOpts.provider : 'all';

  function showPickerNotice(msg, isWarn = true) {
    pickerNotice.hidden = !msg;
    pickerNotice.textContent = msg;
    pickerNotice.classList.toggle('warn', isWarn);
  }

  async function selectModel(pInfo, modelId) {
    try {
      await chooseModel(originView, pInfo, modelId, saveDefaultCheck.checked);
      dialog.close();
    } catch (err) {
      showPickerNotice(err.message);
    }
  }

  function renderPickerBody() {
    const active = resolvedActiveModel(originView);
    activePill.textContent = 'Active: ' + active.label;
    activePill.className = 'picker-active-pill' + (workspace.demo || !active.configured ? ' warn' : '');

    if (workspace.demo && pickerNotice.hidden) {
      showPickerNotice('Demo mode (--demo) runs local echo only. Restart eve web without --demo to switch live models.', true);
    }

    footer.replaceChildren();
    if (!workspace.demo) {
      footer.append(saveDefaultRow);
      const clearBtn = button('Use configured default', async () => {
        if (isRunning(originView)) {
          showPickerNotice('Wait for the active run to finish before switching models.');
          return;
        }
        try {
          if (originView.s.key === 'new') {
            setPendingModel(originView.p, null);
            if (saveDefaultCheck.checked) {
              await api('model', {project: originView.p.id, key: 'new', session: 'new'}, JSON.stringify({clear: true, save_project_default: true}));
              originView.p.prefs.default_model = null;
            }
          } else {
            await api('model', {project: originView.p.id, key: originView.s.key, session: originView.s.id}, JSON.stringify({clear: true, save_project_default: saveDefaultCheck.checked}));
            originView.s.provider = '';
            originView.s.model = '';
            if (saveDefaultCheck.checked) originView.p.prefs.default_model = null;
          }
          await refreshModels(originView);
          rail();
          showPickerNotice('Reverted to configured default.', false);
        } catch (err) {
          showPickerNotice(err.message);
        }
      });
      footer.append(clearBtn);
    }
    footer.hidden = !footer.childElementCount;

    railPane.replaceChildren();
    mainPane.replaceChildren();
    if (!modelsData) {
      const fallback = element('div', null, 'provider-group');
      fallback.append(
        element('b', 'Loading configured providers & models…'),
        element('p', 'Fetching ChatGPT, Gemini, Claude, SubQ & Pi catalogs from /api/v0/models.')
      );
      mainPane.append(fallback);
      return;
    }

    const filterQuery = filterInput.value.trim().toLowerCase();
    const providers = modelsData.providers || [];
    const matchesFor = pInfo => {
      if (!filterQuery) return pInfo.models || [];
      const providerMatches = (pInfo.display_name || '').toLowerCase().includes(filterQuery) ||
        (pInfo.id || '').toLowerCase().includes(filterQuery);
      const modelHits = (pInfo.models || []).filter(m =>
        (m.id || '').toLowerCase().includes(filterQuery) ||
        (m.label || '').toLowerCase().includes(filterQuery)
      );
      return providerMatches && modelHits.length === 0 ? (pInfo.models || []) : modelHits;
    };

    const allBtn = button('', () => {
      selectedProvider = 'all';
      renderPickerBody();
    });
    allBtn.className = 'picker-rail-btn' + (selectedProvider === 'all' ? ' selected' : '');
    const allLeft = element('span', null, 'picker-rail-left');
    allLeft.append(element('span', null, 'state-dot done'), element('span', 'All providers', 'provider-title'));
    const totalCount = providers.reduce((sum, p) => sum + (p.models?.length || 0), 0);
    allBtn.append(allLeft, element('span', String(totalCount), 'picker-rail-count'));
    const onlyStars = selectedProvider === favoritesOnly;
    favoriteTab.className = 'picker-rail-btn favorite-tab' + (onlyStars ? ' selected' : '');
    favoriteTab.setAttribute('aria-pressed', String(onlyStars));
    favoriteCount.textContent = favorites.size;
    railPane.append(allBtn, favoriteTab);

    const readyProviders = providers.filter(p => p.configured);
    const setupProviders = providers.filter(p => !p.configured);
    const appendRailSection = (titleText, list) => {
      if (!list.length) return;
      railPane.append(element('div', titleText, 'picker-rail-label'));
      for (const pInfo of list) {
        const isSel = selectedProvider === pInfo.id;
        const isActProv = !workspace.demo && active.provider === pInfo.id;
        const btn = button('', () => {
          selectedProvider = pInfo.id;
          renderPickerBody();
        });
        btn.className = 'picker-rail-btn' + (isSel ? ' selected' : '');
        const left = element('span', null, 'picker-rail-left');
        const dotCls = isActProv ? 'state-dot running' : (pInfo.configured ? 'state-dot done' : 'state-dot');
        left.append(element('span', null, dotCls), element('span', pInfo.display_name, 'provider-title'));
        btn.append(left, element('span', String(pInfo.models?.length || 0), 'picker-rail-count'));
        railPane.append(btn);
      }
    };
    appendRailSection('Ready', readyProviders);
    appendRailSection('Setup required', setupProviders);

    const shownProviders = onlyStars || selectedProvider === 'all'
      ? providers
      : providers.filter(p => p.id === selectedProvider);

    let renderedGroups = 0;
    for (const pInfo of shownProviders) {
      const matches = matchesFor(pInfo);
      const matchingModels = onlyStars ? matches.filter(m => favorites.has(modelKey(pInfo, m))) : matches;
      if (onlyStars && !matchingModels.length) continue;
      const providerMatches = (pInfo.display_name || '').toLowerCase().includes(filterQuery) ||
        (pInfo.id || '').toLowerCase().includes(filterQuery);
      if (filterQuery && matchingModels.length === 0 && !providerMatches) {
        continue;
      }
      renderedGroups++;
      const group = element('section', null, 'provider-group');
      const head = element('div', null, 'picker-group-head');
      const leftHead = element('div', null, 'provider-head-left');
      leftHead.append(element('span', pInfo.display_name, 'provider-group-name'));
      const rightHead = element('div', null, 'provider-head-right');
      const badge = authPostureLabel(pInfo.auth_source);
      rightHead.append(element('span', badge.text, badge.cls));
      if (!pInfo.configured || pInfo.file_stored) {
        const authBtn = button(pInfo.configured ? 'Manage key' : 'Connect', () => openConnect(pInfo.id));
        authBtn.className = 'picker-connect-btn' + (pInfo.configured ? ' subtle' : '');
        rightHead.append(authBtn);
      }
      head.append(leftHead, rightHead);
      group.append(head);

      if (pInfo.auth_source === 'error' && pInfo.status_note) {
        group.append(element('div', pInfo.status_note, 'picker-group-sub'));
      }

      if (selectedProvider === pInfo.id && pInfo.configured && !workspace.demo) {
        const customRow = element('div', null, 'picker-custom-row');
        const customInput = element('input');
        customInput.type = 'text';
        customInput.placeholder = 'Enter any ' + pInfo.display_name + ' model id…';
        customInput.setAttribute('aria-label', 'Custom model id');
        const useBtn = button('Use model', () => {
          const val = customInput.value.trim();
          if (!val) {
            showPickerNotice('Enter a valid model id first.');
            return;
          }
          selectModel(pInfo, val);
        });
        customInput.onkeydown = e => {
          if (e.key === 'Enter') {
            e.preventDefault();
            useBtn.click();
          }
        };
        customRow.append(customInput, useBtn);
        group.append(customRow);
      }

      if (matchingModels.length) {
        const showAll = selectedProvider !== 'all' || Boolean(filterQuery) || expandedProviders.has(pInfo.id);
        let visibleModels = showAll ? matchingModels : matchingModels.slice(0, 6);
        if (!showAll && active.provider === pInfo.id && active.model &&
            !visibleModels.some(m => m.id === active.model)) {
          const activeEntry = matchingModels.find(m => m.id === active.model);
          if (activeEntry) visibleModels = [activeEntry, ...visibleModels.slice(0, 5)];
        }
        const list = element('div', null, 'model-list');
        for (const m of visibleModels) {
          const isCurrent = !workspace.demo && active.provider === pInfo.id && active.model === m.id;
          const chip = document.createElement('button');
          chip.type = 'button';
          chip.className = 'model-chip' + (isCurrent ? ' active' : '');
          const mainLeft = element('div', null, 'model-row-main');
          mainLeft.append(element('span', m.label || m.id, 'model-chip-name'));
          if (m.label && m.label !== m.id) {
            mainLeft.append(element('span', m.id, 'model-chip-id'));
          }
          const capRow = element('div', null, 'cap-row');
          if (m.image_input) capRow.append(element('span', 'Vision', 'cap-pill teal'));
          if (m.thinking) capRow.append(element('span', 'Reasoning', 'cap-pill teal'));
          if (m.context_tokens) capRow.append(element('span', Math.round(m.context_tokens / 1000) + 'k', 'cap-pill'));
          if (isCurrent) capRow.append(element('span', 'Active', 'cap-pill teal'));
          chip.append(mainLeft, capRow);
          chip.onclick = () => selectModel(pInfo, m.id);
          const tile = element('div', null, 'model-tile');
          tile.append(chip, starButton(pInfo, m));
          list.append(tile);
        }
        group.append(list);
        if (selectedProvider === 'all' && !filterQuery && matchingModels.length > 6) {
          const toggleText = expandedProviders.has(pInfo.id)
            ? 'Show fewer'
            : 'Show all ' + matchingModels.length + ' models';
          const moreBtn = button(toggleText, () => {
            if (expandedProviders.has(pInfo.id)) expandedProviders.delete(pInfo.id);
            else expandedProviders.add(pInfo.id);
            renderPickerBody();
          });
          moreBtn.className = 'show-more-btn';
          group.append(moreBtn);
        }
      } else {
        group.append(element('div', pInfo.configured
          ? 'No cached models yet — enter a model id above or run `' + (pInfo.setup_hint || ('eve models ' + pInfo.id)) + '`.'
          : 'Sign in first to enable models.', 'picker-group-sub'));
      }
      mainPane.append(group);
    }

    if (!renderedGroups && onlyStars && !filterQuery) {
      mainPane.append(element('h3', 'Favorites · ' + profile.name),
        element('p', favorites.size ? 'Your saved models are unavailable in the current catalog.' :
          'Select the star beside a model to save it here.', 'picker-group-sub'),
        button('Browse all models', () => allBtn.click()));
    } else if (renderedGroups === 0) {
      mainPane.append(element('p', 'No models matched "' + filterInput.value.trim() + '". Clear the filter or select a provider on the left to enter a custom model id.', 'picker-group-sub'));
    }
  }

  filterInput.oninput = () => renderPickerBody();
  panel.append(topBar, shell, footer);
  renderPickerBody();
  filterInput.focus();
  await refreshModels(originView);
  if (dialog.open && $('panel-title').textContent === pickerTitle) {
    renderPickerBody();
  }
}
$('model').onclick = () => openModels();

// Everything that says "models" comes through here. With nothing connected
// a list of models is a list of dead ends, so the first stop is a key.
function openModels() {
  if (workspace.demo) return openModelPicker();
  if (modelsData && !modelsData.providers.some(pr => pr.configured)) return openConnect();
  openDockMenu('model');
}

async function chooseModel(v, provider, modelId, saveDefault = false) {
  if (workspace.demo) throw new Error('Demo mode (--demo) runs local echo only. Restart eve web without --demo to use ' + provider.display_name + ' (' + modelId + ').');
  if (!provider.configured) throw new Error('Connect ' + provider.display_name + ' first to use this model.');
  if (isRunning(v)) throw new Error('Wait for the active run to finish before switching models.');
  if (v.s.key !== 'new' && v.s.id !== 'chat') throw new Error('Read-only journal cannot switch models.');
  const fresh = v.s.key === 'new';
  if (!fresh || saveDefault) {
    await api('model', {project: v.p.id, key: v.s.key, session: fresh ? 'new' : v.s.id},
      JSON.stringify({provider: provider.id, model: modelId, save_project_default: saveDefault}));
  }
  if (fresh) setPendingModel(v.p, {provider: provider.id, model: modelId});
  else { v.s.provider = provider.id; v.s.model = modelId; }
  if (saveDefault) {
    v.p.prefs = v.p.prefs || {};
    v.p.prefs.default_model = provider.id + '/' + modelId;
  }
  await refreshModels(v);
  rail();
}

const THINKING = [
  ['off', 'Off', 'The model decides for itself'],
  ['low', 'Low', 'Quick edits and questions'],
  ['medium', 'Medium', 'Everyday work'],
  ['high', 'High', 'Harder bugs and designs'],
  ['max', 'Max', 'Slowest and most expensive']
];
const pendingThinkingKey = p => keyFor('selectedThinking', p.id, 'new', activeProfile()?.id);
function sessionThinking(v = view) {
  return (v.s.key === 'new' ? sessionStorage.getItem(pendingThinkingKey(v.p)) : prefs(v.p, v.s).thinking) || 'off';
}
async function setThinking(v, level) {
  if (v.s.key === 'new') return sessionStorage.setItem(pendingThinkingKey(v.p), level);
  await api('prefs', {project: v.p.id, key: v.s.key}, JSON.stringify({thinking: level}));
  save({...prefs(v.p, v.s), thinking: level}, 'prefs', v.p.id, v.s.key);
}

// The two run controls beside the model. A level the model cannot take has
// no control at all, rather than one that does nothing.
function renderRunControls(v) {
  const caret = () => svgEl('0 0 20 20', 12, 12, [{d:'M5.5 7.5L10 12l4.5-4.5', fill:'none', stroke:'currentColor', 'stroke-width':1.8}]);
  const writable = ['new', 'chat'].includes(v.s.id);
  const paint = (node, key, parts) => {
    if (node.dataset.shown === key) return;
    node.dataset.shown = key;
    node.replaceChildren(...parts(), caret());
  };
  const level = sessionThinking(v), think = $('thinking');
  think.hidden = !writable || !resolvedActiveModel(v).info?.thinking_levels;
  const name = level[0].toUpperCase() + level.slice(1);
  think.setAttribute('aria-label', 'Thinking · ' + name);
  paint(think, level, () => [element('span', 'Thinking', 'control-name'), element('span', name)]);
  const meta = policyMeta(sessionPolicy(v)), policy = $('policy');
  policy.hidden = !writable;
  policy.dataset.mode = meta.code;
  policy.setAttribute('aria-label', 'Tool permission · ' + meta.shortLabel);
  paint(policy, meta.code, () => [element('span', null, 'policy-mark'), element('span', meta.shortLabel)]);
}

let dockMenu = null;
function closeDockMenu(refocus) {
  if (!dockMenu) return;
  const anchor = $(dockMenu);
  dockMenu = null;
  $('dock-menu').hidden = true;
  anchor.setAttribute('aria-expanded', 'false');
  if (refocus) anchor.focus({preventScroll: true});
}

/** The one popover the message box owns: model, thinking or permission. */
/** Keep the open menu inside the window: above the message box when it
 *  fits there, below it when that side has more room. */
function fitDockMenu() {
  const menu = $('dock-menu');
  if (menu.hidden || !menu.offsetParent) return;
  const box = menu.offsetParent.getBoundingClientRect();
  const above = box.top - 14, below = innerHeight - box.bottom - 14;
  const side = above < 300 && below > above ? 'below' : 'above';
  menu.dataset.side = side;
  menu.style.setProperty('--room', Math.max(140, side === 'above' ? above : below) + 'px');
}
addEventListener('resize', fitDockMenu);

function openDockMenu(kind) {
  if (dockMenu === kind) return closeDockMenu(true);
  closeDockMenu();
  toggleMoreMenu(false);
  const v = view, menu = $('dock-menu');
  dockMenu = kind;
  menu.dataset.kind = kind;
  menu.setAttribute('aria-label', {model: 'Choose a model', thinking: 'Thinking level', policy: 'Tool permission'}[kind]);
  $(kind).setAttribute('aria-expanded', 'true');
  menu.replaceChildren();
  menu.hidden = false;
  fitDockMenu();
  const failed = element('p', null, 'dock-error');
  failed.setAttribute('role', 'alert');
  const option = (title, detail, selected, action) => {
    const item = button(null, async () => {
      if (view !== v) return closeDockMenu();
      item.disabled = true;
      try {
        await action();
        if (dockMenu === kind) closeDockMenu(true);
        if (view === v) controls();
      } catch (err) {
        failed.textContent = err.message;
        item.disabled = false;
      }
    });
    item.className = 'dock-option';
    item.setAttribute('aria-pressed', String(Boolean(selected)));
    item.append(element('b', title));
    if (detail) item.append(element('small', detail));
    return item;
  };

  if (kind === 'thinking') {
    const now = sessionThinking(v);
    menu.append(element('h4', 'Thinking'));
    for (const [level, title, detail] of THINKING) {
      menu.append(option(title, detail, level === now, () => setThinking(v, level)));
    }
    if (isRunning(v)) menu.append(element('p', 'Applies from your next message.'));
  } else if (kind === 'policy') {
    const now = sessionPolicy(v);
    menu.append(element('h4', 'When Eve wants to run a tool'));
    for (const [code, title, detail] of [
      ['allow-explicit', 'Run it · YOLO', 'Commands and edits run without asking'],
      ['ask', 'Ask me first', 'You approve or decline each one'],
      ['deny', 'Never', 'Chat only, no commands or edits']
    ]) {
      const item = option(title, detail, code === now, () => code === now ? null : applySessionPolicy(v, code));
      item.disabled = approvalBusy || sending || v.run.state === 'stopping';
      menu.append(item);
    }
    menu.append(element('p', isRunning(v)
      ? 'Choosing Ask or Never stops this run. YOLO also approves the current request.'
      : 'Tools use your account permissions and are not sandboxed.'));
  } else {
    const active = resolvedActiveModel(v);
    const favorites = new Set(activeProfile()?.favorites);
    const ready = (modelsData?.providers || []).filter(pr => pr.configured);
    const all = ready.flatMap(pr => (pr.models || []).map(m => ({pr, m, key: pr.id + '/' + m.id})));
    const isActive = item => item.pr.id === active.provider && item.m.id === active.model;
    const find = element('input');
    find.type = 'search';
    find.placeholder = 'Search your models…';
    find.setAttribute('aria-label', 'Search connected models');
    const list = element('div', null, 'dock-list');
    const draw = () => {
      list.replaceChildren();
      const query = find.value.trim().toLowerCase();
      const hits = all.filter(({pr, m}) => !query || [pr.display_name, m.id, m.label].join(' ').toLowerCase().includes(query));
      const group = (title, items) => {
        if (!items.length) return;
        list.append(element('h4', title));
        for (const item of items) {
          const row = option(item.m.label || item.m.id, title === 'Favorites' ? providerShort(item.pr.id) : item.m.label !== item.m.id ? item.m.id : null,
            isActive(item), () => chooseModel(v, item.pr, item.m.id));
          row.title = item.key;
          list.append(row);
        }
      };
      group('Favorites', hits.filter(item => favorites.has(item.key)));
      for (const pr of ready) {
        const own = hits.filter(item => item.pr === pr && !favorites.has(item.key));
        const shown = query ? own.slice(0, 30) : own.slice(0, 6);
        // The model in use is always in sight, however long the list.
        const current = own.find(isActive);
        if (current && !shown.includes(current)) shown.unshift(current);
        group(pr.display_name, shown);
      }
      if (!list.childElementCount) list.append(element('p', query ? 'No connected model matches. Browse all models to enter an id.' : 'Loading models…'));
    };
    find.oninput = draw;
    const foot = element('div', null, 'dock-foot');
    foot.append(button('Browse all models', () => { closeDockMenu(); openModelPicker(); }),
      button('Connect a provider', () => { closeDockMenu(); openConnect(); }));
    menu.append(find, list, foot);
    draw();
  }
  menu.append(failed);
  const right = $('composer').getBoundingClientRect().right - $(kind).getBoundingClientRect().right;
  menu.style.right = (mobile.matches ? 0 : Math.max(0, right)) + 'px';
  (menu.querySelector('input') || menu.querySelector('[aria-pressed="true"]') || menu.querySelector('button')).focus({preventScroll: true});
  menu.querySelector('[aria-pressed="true"]')?.scrollIntoView({block: 'nearest'});
}
$('thinking').onclick = () => openDockMenu('thinking');
$('policy').onclick = () => openDockMenu('policy');
$('dock-menu').onkeydown = e => {
  const items = [...$('dock-menu').querySelectorAll('button:enabled')];
  const index = items.indexOf(document.activeElement);
  if (e.key === 'Escape') {
    e.preventDefault(); e.stopPropagation();
    closeDockMenu(true);
  } else if (e.key === 'Enter' && e.target.matches('input')) {
    // Enter here picks a model. It must never send the draft behind it.
    e.preventDefault();
    $('dock-menu').querySelector('.dock-option')?.click();
  } else if (['ArrowDown', 'ArrowUp'].includes(e.key) && items.length) {
    e.preventDefault();
    items[index < 0 ? (e.key === 'ArrowDown' ? 0 : items.length - 1)
      : (index + (e.key === 'ArrowUp' ? -1 : 1) + items.length) % items.length].focus();
  }
};
document.addEventListener('pointerdown', e => {
  if (dockMenu && !$('dock-menu').contains(e.target) && !$(dockMenu).contains(e.target)) closeDockMenu();
});

const providerInitial = pr => pr.display_name[0].toUpperCase();

const KEY_PAGES = {
  anthropic: 'https://platform.claude.com/settings/keys',
  openai: 'https://platform.openai.com/api-keys',
  gemini: 'https://aistudio.google.com/apikey',
  xai: 'https://console.x.ai',
  deepseek: 'https://platform.deepseek.com/api_keys'
};

/**
 * Connect a provider: pick one, prove the key, pick a model.
 *
 * One decision per step. The key is checked against the provider's own
 * model list before it is saved, so a typo is caught here instead of in
 * the first message.
 */
async function openConnect(providerId) {
  const v = view;
  openPanel('Connect a provider', 'connect');
  const current = () => dialog.open && dialog.classList.contains('connect') && view === v;
  if (!modelsData) {
    panel.append(element('p', 'Loading providers…', 'meta'));
    await refreshModels(v);
    if (!current()) return;
    if (!modelsData) {
      panel.replaceChildren(element('p', 'Providers could not be loaded.'), button('Try again', () => openConnect(providerId)));
      return;
    }
  }
  const mark = pr => element('span', providerInitial(pr), 'provider-mark');

  function choose() {
    $('panel-title').textContent = 'Connect a provider';
    panel.replaceChildren(element('p', 'Eve needs one model to work with. Use an API key, or a model server already running on this computer.', 'meta'));
    const section = (title, list) => {
      if (!list.length) return;
      const grid = element('div', null, 'connect-grid');
      for (const pr of list) {
        const tile = button(null, () => form(pr));
        tile.className = 'connect-tile';
        const copy = element('span');
        copy.append(element('b', pr.id === 'loopback' ? 'Another local server' : pr.display_name.replace(/ \(Local\)$/, '')),
          element('small', pr.configured ? 'Connected' : pr.keyless_supported ? 'No key needed' : 'API key'));
        if (pr.configured) tile.dataset.ready = '';
        tile.append(mark(pr), copy);
        grid.append(tile);
      }
      panel.append(element('h3', title), grid);
    };
    offerShared();
    // What is offered above is not listed twice; settings takes a key for it.
    const offered = sharedOffers();
    const local = modelsData.providers.filter(pr => pr.keyless_supported);
    section('Cloud', modelsData.providers.filter(pr => !pr.keyless_supported && !offered.includes(pr)));
    section('On this computer', local);
    panel.querySelector('.connect-shared .shared-row button, .connect-tile')?.focus({preventScroll: true});
  }

  /** Providers another tool is signed in to and Eve could use. */
  const sharedOffers = () => workspace.demo ? [] :
    modelsData.providers.filter(pr => pr.shared_from.length && !pr.shared_in_use && !pr.configured);

  /** Logins other tools keep here: offered, never taken. */
  function offerShared() {
    const found = sharedOffers();
    if (!found.length) return;
    const box = element('div', null, 'connect-shared');
    const from = [...new Set(found.flatMap(pr => pr.shared_from))].join(' and ');
    const said = element('p', null, 'connect-status');
    said.setAttribute('role', 'status');
    const use = async list => {
      for (const b of box.querySelectorAll('button')) b.disabled = true;
      try {
        for (const [pr, tool] of list) await api('provider', {}, JSON.stringify({op: 'share', provider: pr.id, source: tool}));
        await refreshModels(v);
        rail();
        if (!current()) return;
        const [pr, tool] = list[0];
        if (list.length === 1) done(modelsData.providers.find(p => p.id === pr.id) || pr, false, tool);
        else openProviders();
      } catch (err) {
        said.textContent = err.message;
        said.classList.add('bad');
        for (const b of box.querySelectorAll('button')) b.disabled = false;
      }
    };
    const grid = element('div', null, 'connect-grid');
    for (const pr of found) {
      // One row per provider. When two tools have a login for it, the
      // operator picks the tool: either key may be the one that still works.
      const row = element('div', null, 'shared-row');
      row.append(mark(pr), element('b', pr.display_name));
      for (const tool of pr.shared_from) {
        row.append(button(tool, () => use([[pr, tool]]), 'Use your ' + tool + ' login for ' + pr.display_name));
      }
      grid.append(row);
    }
    const head = element('div', null, 'line');
    head.append(element('h3', 'Already signed in with ' + from));
    if (found.length > 1) head.append(button('Use all ' + found.length, () => use(found.map(pr => [pr, pr.shared_from[0]]))));
    box.append(head, grid, said, element('small', 'Eve reads the login when it needs it and copies nothing. Stop any time in settings.'));
    panel.append(box);
  }

  function form(pr) {
    const name = pr.display_name, local = pr.keyless_supported;
    $('panel-title').textContent = (pr.file_stored ? 'Manage ' : 'Connect ') + name;
    const box = element('form', null, 'connect-form');
    const field = (caption, input, hint) => {
      const row = element('label');
      row.append(element('span', caption), input);
      if (hint) row.append(element('small', hint));
      return row;
    };
    const key = element('input');
    key.type = 'password';
    key.autocomplete = 'off';
    key.setAttribute('aria-label', name + ' API key');
    key.placeholder = local ? 'Leave empty if your server has no key' : 'Paste your key';
    const url = element('input');
    url.type = 'url';
    url.autocomplete = 'off';
    url.setAttribute('aria-label', name + ' endpoint URL');
    url.placeholder = pr.default_base_url || 'http://127.0.0.1:8080/v1';
    const more = element('details');
    more.append(element('summary', 'Advanced'), field('Endpoint URL', url, 'Only for a proxy or a compatible service.'));
    const status = element('p', null, 'connect-status');
    status.setAttribute('role', 'status');
    const submit = button(pr.file_stored ? 'Replace key' : 'Connect', () => {});
    submit.type = 'submit';
    submit.className = 'primary';
    const back = button('Back', choose);
    const actions = element('div', null, 'connect-actions');
    actions.append(submit, back);

    const say = (text, bad) => { status.textContent = text; status.classList.toggle('bad', Boolean(bad)); };
    const send = async check => {
      const secret = key.value.trim();
      if (!secret && !local) { say('Paste your ' + name + ' key first.', true); key.focus(); return; }
      for (const b of box.querySelectorAll('button, input')) b.disabled = true;
      say(check ? 'Checking with ' + name + '…' : 'Saving…');
      const request = {op: 'connect', provider: pr.id, base_url: url.value.trim(), check};
      if (secret) request.api_key = secret; else request.keyless = true;
      try {
        const saved = await api('provider', {}, JSON.stringify(request));
        key.value = '';
        await refreshModels(v);
        rail();
        if (current()) done(modelsData?.providers.find(p => p.id === pr.id) || pr, saved.checked);
      } catch (err) {
        if (!box.isConnected) return;
        for (const b of box.querySelectorAll('button, input')) b.disabled = false;
        say(err.message, true);
        // Offline is not a bad key. Say so and let the person decide.
        actions.querySelector('.unchecked')?.remove();
        if (err.status === 424) {
          const skip = button('Save without checking', () => send(false));
          skip.className = 'unchecked';
          actions.append(skip);
        }
        (secret ? key : submit).focus();
      }
    };
    box.onsubmit = e => { e.preventDefault(); send(!workspace.demo); };

    if (local) {
      box.append(field('Server address', url, 'Start the server first. Eve asks it for its models.'), field('API key (optional)', key));
    } else {
      box.append(field('API key', key), more);
      if (!pr.default_base_url) more.open = true;
    }
    const note = element('small', 'Checked with ' + name + ', then stored on this computer in credentials.env, readable only by you. Checking does not use tokens.', 'connect-note');
    box.append(status, actions, note);
    if (KEY_PAGES[pr.id]) {
      const link = element('a', 'Get a key at ' + new URL(KEY_PAGES[pr.id]).host + ' ↗');
      link.href = KEY_PAGES[pr.id];
      link.target = '_blank';
      link.rel = 'noreferrer noopener';
      note.before(link);
    }
    if (pr.file_stored) {
      const remove = button('Disconnect', async () => {
        remove.disabled = true;
        try {
          const result = await api('provider', {}, JSON.stringify({op: 'disconnect', provider: pr.id}));
          await refreshModels(v);
          rail();
          if (!current()) return;
          choose();
          panel.prepend(element('p', result.configured ? name + ' now uses ' + (result.status_note || result.auth_source) + '.' : name + ' disconnected.', 'connect-status'));
        } catch (err) { say(err.message, true); remove.disabled = false; }
      });
      remove.className = 'danger';
      actions.append(remove);
    }
    panel.replaceChildren(box);
    (local ? url : key).focus({preventScroll: true});
  }

  function done(pr, checked, sharedFrom) {
    $('panel-title').textContent = pr.display_name + ' connected';
    const said = element('p', checked ? '✓ ' + pr.display_name + ' answered. Choose a model to start with.' : sharedFrom ? 'Eve now uses your ' + sharedFrom + ' login. Choose a model to start with.' : 'Saved, but this provider did not confirm the key. Choose a model to start with.', 'connect-status good');
    const list = element('div', null, 'connect-models');
    // Offer what the provider just said it has, not what Eve guesses it has.
    const own = (pr.models || []).filter(m => m.cached);
    for (const m of (checked && own.length ? own : pr.models || []).slice(0, 8)) {
      const item = button(null, async () => {
        for (const b of list.children) b.disabled = true;
        try {
          await chooseModel(v, pr, m.id);
          dialog.close();
          input.focus();
        } catch (err) {
          said.textContent = err.message;
          said.className = 'connect-status bad';
          for (const b of list.children) b.disabled = false;
        }
      });
      item.className = 'dock-option';
      item.append(element('b', m.label || m.id));
      if (m.label && m.label !== m.id) item.append(element('small', m.id));
      list.append(item);
    }
    const all = button('Browse all models', () => openModelPicker({provider: pr.id}));
    panel.replaceChildren(said, list, all);
    (list.querySelector('button') || all).focus({preventScroll: true});
  }

  const wanted = modelsData.providers.find(pr => pr.id === providerId);
  if (wanted) form(wanted); else choose();
}

// Treat every journal string as text. Markdown is deliberately limited to
// structural elements built with textContent: no HTML and no remote image
// requests. A link needs an explicit click and always shows its host.
function copy(text) {
  const action = button('Copy', async () => {
    try { await navigator.clipboard.writeText(text); action.textContent = 'Copied'; }
    catch { action.textContent = 'Copy blocked'; }
    setTimeout(() => action.textContent = 'Copy', 1800);
  });
  return action;
}

function codeBlock(text, lang) {
  const pre = element('pre');
  if (lang === 'diff') {
    for (const line of text.split('\n')) {
      pre.append(element('span', line + '\n', line.startsWith('+') ? 'plus' : line.startsWith('-') ? 'minus' : ''));
    }
  } else {
    highlight(pre, text, lang);
  }
  return pre;
}

function closeCanvas() {
  $('canvas').hidden = true;
  canvasState = null;
}
$('canvas-close').onclick = closeCanvas;

function renderCanvasBody() {
  if (!canvasState) return;
  const body = $('canvas-body');
  body.replaceChildren();
  const {text, lang, rawLength, mode} = canvasState;
  if (rawLength > text.length) {
    body.append(element('div', 'Preview and actions limited to the first 65,536 characters.', 'truth-banner'));
  }
  if (mode === 'raw') {
    body.append(codeBlock(text, 'text'));
    return;
  }
  let shown = text;
  if (lang === 'json') {
    try { shown = JSON.stringify(JSON.parse(text), null, 2); } catch {}
  }
  if (['md', 'markdown'].includes(lang)) {
    markdown(body, shown, false);
  } else {
    body.append(codeBlock(shown, lang));
  }
}

function openCanvas(source, type = 'text', title = '') {
  const lang = /^[\w+-]{1,25}$/.test(type) ? type : 'text';
  const text = source.slice(0, 65536);
  const toggleable = ['md', 'markdown', 'json', 'diff'].includes(lang);
  canvasState = {text, lang, rawLength: source.length, mode: 'formatted'};
  $('canvas-title').textContent = title || (lang + ' · Preview');
  $('canvas-type').textContent = lang;
  $('canvas-mode').hidden = !toggleable;
  $('canvas-mode').textContent = 'Raw';
  $('canvas-mode').onclick = () => {
    if (!canvasState) return;
    canvasState.mode = canvasState.mode === 'formatted' ? 'raw' : 'formatted';
    $('canvas-mode').textContent = canvasState.mode === 'formatted' ? 'Raw' : 'Formatted';
    renderCanvasBody();
  };
  $('canvas-copy').onclick = async () => {
    const btn = $('canvas-copy');
    try { await navigator.clipboard.writeText(text); btn.textContent = 'Copied'; }
    catch { btn.textContent = 'Copy blocked'; }
    setTimeout(() => btn.textContent = 'Copy', 1800);
  };
  $('canvas-download').onclick = () => {
    const url = URL.createObjectURL(new Blob([text], {type: 'text/plain'}));
    const link = element('a');
    link.href = url; link.download = 'eve-' + lang + '.txt'; link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  };
  $('canvas').hidden = false;
  renderCanvasBody();
}

function artifact(source, type = 'text', title = '') {
  if (dialog.open && dialog.classList.contains('settings-page')) dialog.close();
  openCanvas(source, type, title);
}

const LINK = /^https?:\/\//i;
function appendLink(node, text, href) {
  let url;
  try { url = LINK.test(href) ? new URL(href) : null; } catch { url = null; }
  if (!url) { node.append(text); return false; }
  const link = element('a', text, 'md-link');
  link.href = url.href;
  link.title = url.href;
  link.target = '_blank';
  link.rel = 'noreferrer noopener';
  node.append(link);
  // The label is the model's claim. The host is where the click really goes.
  if (!text.toLowerCase().includes(url.host)) node.append(element('span', ' (' + url.host + ')', 'md-host'));
  return true;
}

const INLINE = /(`+)(.+?)\1(?!`)|!?\[([^\]\n]+)\]\(([^()\s]+(?:\([^()\s]*\)[^()\s]*)*)\)|\*\*(.+?)\*\*|~~(.+?)~~|\*([^*\s](?:[^*\n]*[^*\s])?)\*|(https?:\/\/[^\s<>"'`]+)/g;
function appendInlineMarkdown(node, text, depth = 0) {
  // Bound the pattern: a pathological line stays readable as plain text.
  if (depth > 4 || text.length > 8000) { node.append(text); return; }
  let from = 0;
  for (const match of text.matchAll(INLINE)) {
    if (match.index > from) node.append(text.slice(from, match.index));
    from = match.index + match[0].length;
    const [whole, , code, label, href, strong, struck, em, bare] = match;
    if (code != null) {
      node.append(element('code', /^ .*\S.* $/.test(code) ? code.slice(1, -1) : code));
    } else if (label != null) {
      if (LINK.test(href)) appendLink(node, label, href);
      else node.append(whole);
    } else if (bare) {
      const url = bare.replace(/[.,;:!?)\]]+$/, '');
      appendLink(node, url, url);
      if (url.length < bare.length) node.append(bare.slice(url.length));
    } else {
      const child = element(strong != null ? 'strong' : struck != null ? 's' : 'em');
      appendInlineMarkdown(child, strong ?? struck ?? em, depth + 1);
      node.append(child);
    }
  }
  if (from < text.length) node.append(text.slice(from));
}

const words = list => new Set(list.split(' '));
const C_WORDS = 'if else for while do switch case default break continue return const static struct enum void int char bool float double long unsigned true false';
const JS_WORDS = 'async await break case catch class const continue default delete do else export extends false finally for from function if import in instanceof interface let new null of return static super switch this throw true try type typeof undefined var void while yield';
const KEYWORDS = {
  rust: words('as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while'),
  js: words(JS_WORDS),
  python: words('and as assert async await break class continue def del elif else except False finally for from global if import in is lambda None nonlocal not or pass raise return True try while with yield'),
  shell: words('if then else elif fi for in do done while until case esac function return local export set unset exit'),
  go: words('break case chan const continue default defer else false for func go if import interface map nil package range return select struct switch true type var'),
  c: words(C_WORDS + ' auto class namespace new delete private protected public template this throw try catch using virtual final import package extends implements null nullptr'),
  data: words('true false null yes no')
};
const LANGUAGES = {rs:'rust', rust:'rust', js:'js', jsx:'js', ts:'js', tsx:'js', javascript:'js', typescript:'js', mjs:'js', cjs:'js',
  py:'python', python:'python', sh:'shell', bash:'shell', zsh:'shell', shell:'shell', console:'shell', go:'go',
  c:'c', h:'c', cpp:'c', 'c++':'c', java:'c', kotlin:'c', json:'data', toml:'data', yaml:'data', yml:'data'};
const hashComments = ['python', 'shell', 'data'];

/** Colour source text without changing it: the spans join back to `text`. */
function highlight(pre, text, lang) {
  const family = LANGUAGES[String(lang || '').toLowerCase()];
  if (!family || text.length > 65536) { pre.textContent = text; return; }
  const known = KEYWORDS[family];
  const comment = hashComments.includes(family) ? '#[^\\n]*' : '\\/\\/[^\\n]*|\\/\\*[\\s\\S]*?(?:\\*\\/|$)';
  // Rust lifetimes share the quote with characters, so only a closed one counts.
  const single = family === 'rust' ? "'(?:\\\\.[^'\\n]*|[^'\\\\\\n])'" : "'(?:\\\\.|[^'\\\\\\n])*'";
  const ticks = family === 'js' ? '|`(?:\\\\[\\s\\S]|[^`\\\\])*`' : '';
  const token = new RegExp('(' + comment + ')|("(?:\\\\[\\s\\S]|[^"\\\\\\n])*"|' + single + ticks +
    ')|\\b(\\d[\\w.]*)|([A-Za-z_$][\\w$]*)', 'g');
  let from = 0;
  for (const match of text.matchAll(token)) {
    // `$#` and `a#b` are not comments in a shell.
    if (match[1] && match[1][0] === '#' && match.index && !/\s/.test(text[match.index - 1])) continue;
    const end = match.index + match[0].length;
    const cls = match[1] ? 'tok-comment' : match[2] ? 'tok-string' : match[3] ? 'tok-number' :
      known.has(match[4]) ? 'tok-key' : /^[A-Z]/.test(match[4]) ? 'tok-type' : text[end] === '(' ? 'tok-call' : '';
    if (!cls) continue;
    if (match.index > from) pre.append(text.slice(from, match.index));
    pre.append(element('span', match[0], cls));
    from = end;
  }
  pre.append(text.slice(from));
}

function codeFigure(code, lang, actions) {
  const figure = element('figure'), caption = element('figcaption', null, 'line');
  caption.append(element('span', lang, 'code-lang'));
  const figActions = element('span', null, 'fig-actions');
  figActions.append(copy(code));
  if (actions) figActions.append(button('Preview', () => artifact(code, lang, lang + ' · Code')));
  caption.append(figActions);
  figure.append(caption, codeBlock(code, lang));
  return figure;
}

const tableCells = line => line.trim().replace(/^\|/, '').replace(/(?<!\\)\|$/, '')
  .split(/(?<!\\)\|/).map(cell => cell.trim().replaceAll('\\|', '|'));
const tableRule = line => line != null && line.includes('-') && line.includes('|') && /^[\s|:-]+$/.test(line) &&
  tableCells(line).every(cell => /^:?-+:?$/.test(cell));

function markdown(parent, text, actions = true, depth = 0) {
  if (/^(diff --git |@@ |--- .*\n\+\+\+ )/.test(text)) {
    if (actions) parent.append(button('Review diff', () => artifact(text, 'diff', 'Diff preview')));
    parent.append(codeBlock(text, 'diff'));
    return;
  }
  const lines = text.split('\n');
  let lists = [], prose = null, blank = false;
  const host = () => lists.length ? lists.at(-1).item : parent;
  const flush = () => {
    if (!prose) return;
    const {node, parts} = prose;
    prose = null;
    parts.forEach((part, index) => {
      const hard = / {2,}$|\\$/.test(part);
      const last = index === parts.length - 1;
      appendInlineMarkdown(node, (hard ? part.replace(/ {2,}$|\\$/, '') : part.trimEnd()) + (hard || last ? '' : ' '));
      if (hard && !last) node.append(element('br'));
    });
  };
  const closeLists = () => { flush(); lists = []; };
  const block = node => { flush(); host().append(node); };

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i], trimmed = line.trim();
    const indent = line.length - line.trimStart().length;
    if (!trimmed) { flush(); blank = true; continue; }
    const wasBlank = blank;
    blank = false;
    const item = line.match(/^(\s*)([-*+]|\d{1,9}[.)])\s+(.*)$/);
    // Text back at the margin after a gap ends the list; a wrapped line does not.
    if (lists.length && !item && indent <= lists.at(-1).indent && (wasBlank || /^(#{1,6} |>|`{3}|~{3}|\|)/.test(trimmed))) closeLists();

    const fence = trimmed.match(/^(`{3,}|~{3,})\s*([^`]*)$/);
    if (fence) {
      const code = [], close = new RegExp('^\\s*' + fence[1][0] + '{' + fence[1].length + ',}\\s*$');
      // An unclosed fence is a reply still being written: show it as code.
      while (++i < lines.length && !close.test(lines[i])) {
        code.push(lines[i].slice(Math.min(indent, lines[i].length - lines[i].trimStart().length)));
      }
      const lang = fence[2].trim().split(/\s/)[0] || 'text';
      block(codeFigure(code.length ? code.join('\n') + '\n' : '', lang, actions));
      continue;
    }
    if (/^([-*_])(\s*\1){2,}$/.test(trimmed)) { closeLists(); parent.append(element('hr', null, 'md-hr')); continue; }
    const heading = trimmed.match(/^(#{1,6}) (.*)$/);
    if (heading) {
      const node = element(heading[1].length <= 2 ? 'h3' : 'h4');
      appendInlineMarkdown(node, heading[2]);
      block(node);
      continue;
    }
    if (trimmed.startsWith('>') && depth < 4) {
      const quoted = [];
      for (; i < lines.length && lines[i].trim().startsWith('>'); i++) quoted.push(lines[i].trim().replace(/^> ?/, ''));
      i--;
      const node = element('blockquote', null, 'md-quote');
      markdown(node, quoted.join('\n'), actions, depth + 1);
      block(node);
      continue;
    }
    if (trimmed.includes('|') && tableRule(lines[i + 1]) &&
        tableCells(trimmed).length === tableCells(lines[i + 1]).length) {
      const align = tableCells(lines[i + 1]).map(cell => cell.endsWith(':') ? cell.startsWith(':') ? 'center' : 'end' : '');
      const table = element('table'), head = element('thead'), body = element('tbody');
      const addRow = (target, tag, cells) => {
        const tr = element('tr');
        align.forEach((side, column) => {
          const cell = element(tag, null, side && 'cell-' + side);
          appendInlineMarkdown(cell, cells[column] || '');
          tr.append(cell);
        });
        target.append(tr);
      };
      addRow(head, 'th', tableCells(trimmed));
      for (i += 2; i < lines.length && lines[i].trim() && lines[i].includes('|'); i++) addRow(body, 'td', tableCells(lines[i]));
      i--;
      table.append(head, body);
      const wrap = element('div', null, 'md-table');
      wrap.append(table);
      block(wrap);
      continue;
    }
    if (item) {
      flush();
      while (lists.length && indent < lists.at(-1).indent) lists.pop();
      const tag = /\d/.test(item[2]) ? 'ol' : 'ul';
      let top = lists.at(-1);
      const nested = top && indent >= top.indent + 2 && lists.length < 8;
      if (top && !nested && top.node.localName !== tag) { lists.pop(); top = null; }
      if (!top || nested) {
        const node = element(tag, null, 'md-list');
        // The source's own number survives an interruption by a code block.
        if (tag === 'ol') node.start = parseInt(item[2], 10);
        host().append(node);
        lists.push({indent, node, item: null});
        top = lists.at(-1);
      }
      const li = element('li');
      top.node.append(li);
      top.item = li;
      const task = item[3].match(/^\[([ xX])\]\s+(.*)$/);
      if (task) {
        const box = element('input');
        box.type = 'checkbox';
        box.checked = task[1] !== ' ';
        box.disabled = true;
        box.setAttribute('aria-label', box.checked ? 'Done' : 'Not done');
        li.classList.add('md-task');
        li.append(box);
      }
      const body = element('span');
      li.append(body);
      prose = {node: body, parts: [task ? task[2] : item[3]]};
      continue;
    }
    if (!prose) {
      const node = element('p');
      host().append(node);
      prose = {node, parts: []};
    }
    prose.parts.push(line.trimStart());
  }
  flush();
}

function decode(event) {
  const raw = new TextDecoder().decode(Uint8Array.from(atob(event.payload), c => c.charCodeAt(0)));
  const split = event.kind === 'custom' ? raw.indexOf('\n') : -1;
  const tag = split < 0 ? '' : raw.slice(0, split);
  const text = raw.slice(split + 1);
  let fact;
  if (tag === 'eve/run-fact-v0' || tag === 'eve/session-phase-v0' || tag === 'eve/provider-failure-v0') {
    try { const data = JSON.parse(text); if (data?.v === 1) fact = data; } catch {}
  }
  return {event, raw, tag, text, fact};
}

// Journal tags are contract names. Raw records keep them; headings do not.
const RECORD_LABELS = {
  'eve/chat-user-v0': 'Your prompt',
  'eve/chat-steer-v0': 'Steering note',
  'eve/edit-receipt-v0': 'Edit receipt',
  'eve/harness-v0': 'Run settings',
  'eve/turn-provider-v0': 'Model used',
  'eve/loop-turn-v0': 'Loop step',
  usage: 'Token usage',
  message: 'Reply'
};
const PHASE_LABELS = {RUNNING: 'Running', DONE: 'Finished', FAILED: 'Failed', WAITING_FOR_HUMAN: 'Waiting for you'};
const bookkeeping = ({event, tag, fact}) => Boolean(fact?.phase && fact.phase !== 'FAILED') || event.kind === 'usage' ||
  ['eve/harness-v0', 'eve/turn-provider-v0', 'eve/loop-turn-v0'].includes(tag);

const CALL_LABELS = {message: 'Tool output', 'call-admitted': 'Tool started', 'call-settled': 'Tool finished'};
// AllowedByPolicy reads as "Allowed by policy". Expanded rows keep the record.
const decisionLabel = decision => decision === 'AllowedByAsk' ? 'Approved when asked'
  : decision === 'DeniedByAsk' ? 'Denied when asked'
  : decision === 'AllowedBySession' ? 'Allowed for this session'
  : String(decision).replace(/([a-z])([A-Z])/g, (_, a, b) => a + ' ' + b.toLowerCase());

// A call that has started names its tool and arguments, but no result yet.
function startedCall({raw}) {
  const [head, ...rest] = raw.split('\n');
  const tool = head.startsWith('tool=') ? head.slice(5) : '';
  let subject = '';
  try {
    const args = JSON.parse(rest.join('\n'));
    if (tool === 'tool/helpers' && typeof args.tasks === 'string') {
      try { args.tasks = [].concat(JSON.parse(args.tasks)).join(' · '); } catch { /* One task, sent as plain text. */ }
    }
    subject = [args.command, args.path, args.file, args.pattern, args.query, ...Object.values(args)]
      .find(value => typeof value === 'string' && value) || '';
  } catch { /* Arguments that are not JSON stay in the expanded record. */ }
  return {tool, subject: subject.replace(/\s+/g, ' ').slice(0, 200)};
}

// What a tool does, while it runs and once it has. Other tools keep their name.
const TOOL_VERBS = {
  'tool/shell': ['Running', 'Ran'], 'bash/run': ['Running', 'Ran'],
  'fs/read': ['Reading', 'Read'], 'fs/write': ['Writing', 'Wrote'],
  'tool/edit': ['Editing', 'Edited'], 'fs/edit': ['Editing', 'Edited'],
  'fs/list': ['Listing', 'Listed'], 'tool/search': ['Searching', 'Searched'],
  'tool/helpers': ['Helpers working on', 'Helpers looked into'],
  'tool/ask_user': ['Asking you', 'Asked you'],
  'git/status': ['Checking git status', 'Checked git status'],
  'git/diff': ['Reading the diff', 'Read the diff'],
  'git/log': ['Reading git history', 'Read git history']
};
// The same tools as a request, for the approval card.
const TOOL_ASKS = {
  'tool/shell': 'run a command', 'bash/run': 'run a command',
  'fs/read': 'read a file', 'fs/write': 'write a file', 'fs/list': 'list a folder',
  'tool/edit': 'edit a file', 'fs/edit': 'edit a file', 'tool/search': 'search the project',
  'tool/helpers': 'start helpers that can only read',
  'tool/ask_user': 'ask you a question',
  'git/status': 'check git status', 'git/diff': 'read the diff', 'git/log': 'read git history'
};
const toolVerb = (tool, done) => TOOL_VERBS[tool]?.[done ? 1 : 0] || (done ? tool : 'Running ' + tool);
const SHELLS = ['tool/shell', 'bash/run'];
const EDITS = ['tool/edit', 'fs/edit', 'fs/write'];

const spent = ms => ms < 1000 ? ms + ' ms' : ms < 59950 ? (ms / 1000).toFixed(1) + ' s'
  : Math.floor(Math.round(ms / 1000) / 60) + 'm ' + String(Math.round(ms / 1000) % 60).padStart(2, '0') + 's';

function callHead(summary, tool, subject, done, dot) {
  const verb = element('span', toolVerb(tool, done), 'row-verb');
  verb.title = tool;
  summary.replaceChildren(element('span', null, dot), verb);
  if (!subject) return;
  const shell = SHELLS.includes(tool);
  const words = element('span', shell ? withoutFolder(subject) : subject, 'row-subject' + (shell ? ' command' : ''));
  if (words.textContent !== subject) words.title = subject;
  summary.append(words);
}

// Commands already start in the project folder. Models often say so again, and
// on a phone "cd /the/whole/path &&" was all a row had room for.
function withoutFolder(command) {
  const root = view?.p.root;
  if (!root) return command;
  for (const path of [root, `'${root}'`, `"${root}"`]) {
    for (const joint of [' && ', '; ', ' ; ']) {
      const lead = 'cd ' + path + joint;
      if (command.startsWith(lead) && command.length > lead.length) return command.slice(lead.length);
    }
  }
  return command;
}

// The row for one tool call: what ran, on what, and how it went.
function callSummary(summary, item) {
  const {fact} = item;
  if (item.event.kind === 'call-admitted') {
    const {tool, subject} = startedCall(item);
    if (tool) {
      summary.parentElement.dataset.tool = tool;
      callHead(summary, tool, subject, false, 'state-dot');
      return;
    }
  }
  // The settled fact that follows says more than the records before it.
  if (fact?.kind !== 'call') { if (!summary.firstElementChild) summary.textContent = describe(item); return; }
  const status = activityStatus(item);
  summary.parentElement.settledBy = item;
  summary.parentElement.dataset.tool = fact.tool;
  callHead(summary, fact.tool, fact.subject, true, 'state-dot ' + status);
  // A time too short to notice says nothing; the record inside keeps it.
  const meta = [status === 'done' ? '' : fact.status, summary.parentElement.dataset.allowed === 'asked' ? 'you approved' : '', fact.took_ms >= 100 ? spent(fact.took_ms) : ''].filter(Boolean).join(' · ');
  if (meta) summary.append(element('span', meta, 'row-meta'));
}

// Calls that never got a result: their run was stopped, or died. Recovery
// closes such a call with a bare settled record, which is no result either.
function stopCalls(v) {
  for (const group of v.calls.values()) {
    if (!('inflight' in group.dataset)) continue;
    delete group.dataset.inflight;
    group.firstChild.firstElementChild?.classList.remove('running');
    const verb = group.querySelector('summary > .row-verb');
    if (verb) verb.textContent = 'Stopped';
  }
}

// A call the standing policy let through needs no row of its own: the record
// joins the call it allowed. A decision somebody made keeps its row. An edit's
// receipt joins the edit.
function callItBelongsTo(v, {fact, tag}) {
  if (tag === 'eve/edit-receipt-v0') return [...v.calls.values()].findLast(group => EDITS.includes(group.dataset.tool)) || null;
  if (fact?.kind !== 'approval' || !['AllowedByPolicy', 'AllowedBySession', 'AllowedByAsk'].includes(fact.decision)) return null;
  const call = [...v.calls.values()].findLast(group => group.dataset.tool === fact.tool && !('allowed' in group.dataset));
  if (call) {
    call.dataset.allowed = fact.decision === 'AllowedByAsk' ? 'asked' : '';
    // A quick call is over before its approval is on record.
    if (call.settledBy) callSummary(call.firstChild, call.settledBy);
  }
  return call || null;
}

// What a refused or pending call was about: the scope holds its arguments.
function approvalSubject(fact) {
  try {
    const args = JSON.parse(fact.scope);
    return withoutFolder(String(args.command || args.path || args.query || '').replace(/\s+/g, ' ').slice(0, 200));
  } catch { return ''; }
}

function describe({event, tag, fact}) {
  if (tag === 'eve/provider-failure-v0' && fact) {
    if (fact.class === 'too long') return 'Message too long · ' + fact.detail;
    return 'Provider error · ' + (fact.provider || 'provider') + ' · ' + (fact.detail || fact.class || 'failed');
  }
  if (fact?.kind === 'approval') return [decisionLabel(fact.decision), fact.tool, approvalSubject(fact)].filter(Boolean).join(' · ');
  if (fact?.kind === 'call') return [fact.tool, fact.status, fact.took_ms + ' ms'].join(' · ');
  if (fact?.phase) return PHASE_LABELS[fact.phase] || fact.phase;
  if (event.kind === 'recovered-tail') return 'Recovered journal tail';
  if (event.call) return (CALL_LABELS[event.kind] || event.kind) + ' · ' + event.call;
  return RECORD_LABELS[tag || event.kind] || tag || event.kind;
}

function activityStatus(item) {
  const fact = item.fact;
  if (fact?.kind === 'call') {
    return ['ok','done'].includes(fact.status) ? 'done' : fact.status === 'failed' ? 'failed' : 'running';
  }
  if (fact?.kind === 'approval') {
    return /^Allowed|^approved$/.test(fact.decision) ? 'done' : /^Denied|^denied$/.test(fact.decision) ? 'failed' : 'waiting';
  }
  return '';
}

function activity(item, raw = false) {
  const {event, fact, text} = item;
  const details = element('details');
  const dotCls = activityStatus(item);
  if (dotCls) details.dataset.status = dotCls;
  const summary = element('summary');
  if (dotCls) summary.append(element('span', null, 'state-dot ' + dotCls));
  summary.append(element('span', describe(item)), element('span', '#' + event.sequence, 'row-meta'));
  details.append(summary);
  const body = raw ? item.raw : fact?.kind === 'approval' ? [fact.scope, fact.detail].join('\n') :
    fact?.kind === 'call' ? [fact.subject, fact.arguments, fact.reason].filter(Boolean).join('\n') : text;
  const actionRow = element('div', null, 'card-actions');
  actionRow.append(copy(body), button('Preview', () => artifact(body, /^(diff --git |@@ |--- )/.test(body) ? 'diff' : 'text', describe(item))));
  details.append(element('pre', body), actionRow);
  if (raw) details.append(element('pre', JSON.stringify(event, null, 2)));
  return details;
}

// A choice still being saved: whether it was. A message sent meanwhile would
// run under the old policy, so sending waits for this.
let policySave = null;
function applySessionPolicy(v, nextPolicy, expected) {
  if (!v || !['new', 'chat'].includes(v.s.id) || approvalBusy) return;
  const save = savePolicy(v, nextPolicy, expected);
  policySave = save;
  return save.finally(() => { if (policySave === save) policySave = null; });
}

async function savePolicy(v, nextPolicy, expected) {
  const canonical = normalizePolicy(nextPolicy);
  approvalBusy = true;
  try {
    const query = {project: v.p.id, key: v.s.key, session: v.s.id};
    if (expected) query.expected_policy = expected;
    const change = await api('policy', query, JSON.stringify({policy: canonical}));
    if (v.s.key === 'new') {
      setPendingPolicy(v.p, canonical);
    } else {
      v.s.approval = change.active_policy;
      v.run.next_policy = change.next_policy;
    }
    const meta = policyMeta(canonical);
    v.flash = change.next_policy ? '' : meta.fullLabel + ' active';
    if (v !== view) return true;
    if (canonical === 'allow-explicit' && v.run?.pending_approval) {
      v.run.pending_approval = null;
      renderApprovalDock(v);
    }
    controls();
    showState(v);
    if (dialog.open && $('panel-title').textContent.startsWith('Tools')) dialog.close();
    if (v.s.key !== 'new') follow(v);
    return true;
  } catch (err) {
    fail(err.message);
    return false;
  } finally {
    approvalBusy = false;
    controls();
  }
}

function renderApprovalCard(container, v, compact, decide = null) {
  const pending = v.run?.pending_approval;
  if (!pending) return;
  const card = element('div', null, 'card approval-card');
  const head = element('div', null, 'line');
  const title = element('b', TOOL_ASKS[pending.tool] ? 'Eve wants to ' + TOOL_ASKS[pending.tool] : 'Eve wants to use ' + pending.tool);
  title.title = pending.tool;
  head.append(title);
  const badges = element('span', null, 'line');
  badges.append(element('span', pending.scope, 'pill warn'));
  if (pending.destructive) badges.append(element('span', 'Destructive', 'pill off'));
  head.append(badges);
  card.append(
    head,
    element('div', 'Working directory · ' + v.p.root, 'meta approval-root'),
    element('div', pending.reason, 'meta'),
    element('pre', pending.detail || pending.raw)
  );
  const actions = element('div', null, 'actions');
  const answer = decide || (decision => answerApproval(v, pending.qid, decision));
  const approve = button(approvalBusy ? 'Sending…' : 'Approve (' + pending.scope.toLowerCase() + ')', () => answer('y'));
  approve.className = 'approve';
  const yoloBtn = (!decide && sessionPolicy(v) !== 'allow-explicit' && ['new', 'chat'].includes(v.s.id))
    ? button('Approve & enable YOLO', () => applySessionPolicy(v, 'allow-explicit'))
    : null;
  if (yoloBtn) yoloBtn.className = 'approve yolo';
  const deny = button('Deny', () => answer('n'));
  deny.className = 'deny';
  approve.disabled = approvalBusy || v.run.state === 'stopping';
  if (yoloBtn) yoloBtn.disabled = approvalBusy || v.run.state === 'stopping';
  deny.disabled = approvalBusy || v.run.state === 'stopping';
  actions.append(approve, deny);
  if (yoloBtn) actions.append(yoloBtn);
  card.append(actions);
  if (compact) container.replaceChildren(card);
  else container.append(card);
}

async function answerApproval(v, qid, decision) {
  if (approvalBusy) return;
  approvalBusy = true;
  renderApprovalDock(v);
  try {
    await api('approval', {project: v.p.id, key: v.s.key, session: v.s.id, qid}, decision);
    notice(decision === 'y' ? 'Approval granted · resuming…' : 'Approval denied · settling…');
    if (dialog.open && $('panel-title').textContent.startsWith('Tools')) inspect(true);
  } catch (err) {
    fail(err.message);
  } finally {
    approvalBusy = false;
    follow(v);
  }
}

function renderApprovalDock(v) {
  const box = $('approval');
  if (v !== view) return;
  const asked = v?.run?.pending_question;
  if (asked) return renderQuestion(box, v, asked);
  if (!v?.run?.pending_approval) {
    v.approvalKey = null;
    box.hidden = true;
    box.replaceChildren();
    updateJumpBottom();
    return;
  }
  const scroll = $('scroll');
  // Keep the focused button mounted when polling returns the same question.
  const key = JSON.stringify([v.run.run, v.run.pending_approval, sessionPolicy(v), approvalBusy, v.run.state]);
  if (!box.hidden && v.approvalKey === key) return;
  v.approvalKey = key;
  const wasHidden = box.hidden;
  const nearBottom = !v.items.length || scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight < 180;
  box.hidden = false;
  renderApprovalCard(box, v, true);
  if (wasHidden && nearBottom) {
    scroll.scrollTop = scroll.scrollHeight;
  }
  updateJumpBottom();
}

// A question Eve asked in the middle of its work. Redrawn only when the
// question changes, so an answer being typed is never lost to a poll.
function renderQuestion(box, v, {qid, ask}) {
  const closed = v.run.state === 'stopping';
  const key = 'ask ' + qid + closed;
  if (!box.hidden && v.approvalKey === key) return;
  v.approvalKey = key;
  const card = element('div', null, 'card approval-card question-card');
  card.append(element('b', ask.question));
  const send = async text => {
    if (!text.trim()) return;
    for (const node of card.querySelectorAll('button, input')) node.disabled = true;
    try {
      await api('answer', {project: v.p.id, key: v.s.key, session: v.s.id, qid}, text);
      notice('Answered · resuming…');
    } catch (err) {
      v.approvalKey = null;
      fail(err.message);
    }
    follow(v);
  };
  const choices = element('div', null, 'question-choices');
  for (const option of ask.options) choices.append(button(option, () => send(option)));
  const own = element('form', null, 'line');
  const box2 = element('input');
  box2.type = 'text';
  box2.maxLength = 1000;
  box2.placeholder = 'Or write your own answer';
  box2.setAttribute('aria-label', 'Your own answer');
  const reply = button('Answer', null);
  reply.type = 'submit';
  own.append(box2, reply);
  own.onsubmit = e => { e.preventDefault(); send(box2.value); };
  card.append(choices, own);
  for (const node of card.querySelectorAll('button, input')) node.disabled = closed;
  box.hidden = false;
  box.replaceChildren(card);
  scrollToBottom(v);
  updateJumpBottom();
}

// Work toward a goal: rounds of work, each checked by a session of its own.
let nextIsGoal = false;
function openGoalForm() {
  toggleMoreMenu(false);
  const v = view;
  openPanel('Work toward a goal', 'setup');
  panel.append(element('p', 'Eve keeps working by itself until the goal is met. Each time it stops, a separate check reads the files and sends it back if something is missing. It pauses when it needs you, and after ' + 8 + ' rounds.'));
  const field = (text, node, hint) => {
    const wrap = element('label', text, 'field');
    node.placeholder = hint;
    wrap.append(node);
    panel.append(wrap);
    return node;
  };
  const area = rows => { const node = element('textarea'); node.rows = rows; return node; };
  const task = field('What should be done?', area(4), 'Add a dark mode to the settings page');
  task.value = input.value;
  const done = field('How will you know it is done? (optional)', area(2), 'The switch works, is remembered, and every page follows it');
  const check = field('A command that must succeed (optional)', element('input'), 'npm test');
  check.type = 'text';
  check.spellcheck = false;
  const said = element('p', '', 'warn');
  said.setAttribute('role', 'alert');
  const running = isRunning(v);
  const start = button(running ? 'Queue this goal' : 'Start', () => {
    if (view !== v) return;
    const text = [task.value.trim(), done.value.trim() && 'Done when: ' + done.value.trim().replace(/\s*\n\s*/g, ' '),
      check.value.trim() && 'Check: ' + check.value.trim()].filter(Boolean).join('\n');
    if (!task.value.trim()) { said.textContent = 'Say what should be done.'; return; }
    if (bytes(text) > 4000) { said.textContent = 'A goal can be up to 4,000 characters. Put longer notes in a file and name it.'; return; }
    // `/word` and `/owner/word` are commands; the host knows for certain.
    if (/^(!|\/(?![/*])[^\s/]*(\/[^\s/]*)?(\s|$))/.test(text)) { said.textContent = 'A goal is a task in plain words, not a command.'; return; }
    dialog.close();
    input.value = text;
    input.dispatchEvent(new Event('input'));
    nextIsGoal = true;
    if (isRunning(v)) enqueue();
    else if (!$('send').disabled) $('composer').requestSubmit();
    else nextIsGoal = false;
  });
  start.className = 'primary';
  const actions = element('div', null, 'actions');
  actions.append(start);
  panel.append(said, actions);
  task.focus();
}
$('start-goal').onclick = openGoalForm;

function goalRow(title, detail, kind) {
  const row = element('details', null, 'goal-row ' + kind);
  row.append(element('summary', title));
  if (detail) row.append(element('p', detail));
  else row.classList.add('bare');
  $('events').append(row);
}
function goalFact(v, {kind, detail}) {
  v.checking = kind === 'goal-checking';
  if (kind === 'goal-done') goalRow('Goal met · checked separately', detail, 'done');
  if (kind === 'goal-waiting') goalRow('Paused · waiting for you', detail, 'wait');
  if (kind === 'goal-paused') goalRow('Paused · ' + detail, '', 'wait');
}
function renderGoal(v) {
  const box = $('goal'), goal = v.run?.goal;
  const running = isRunning(v);
  const key = goal ? JSON.stringify([goal, running, v.checking]) : '';
  if (box.dataset.shown === key) return;
  box.dataset.shown = key;
  box.hidden = !goal;
  box.replaceChildren();
  if (!goal) return;
  const line = element('div', null, 'line');
  const text = element('span', goal.objective.split('\n')[0], 'goal-text');
  text.title = goal.objective;
  line.append(element('b', 'Goal'), text, element('span', running ? v.checking ? 'Checking the work…' : 'Working…' + (goal.current ? ' · ' + goal.current : '') : (goal.current || 'Paused') + ' · your next message goes on with it', 'meta'));
  const stop = button('Give up goal', async () => {
    stop.disabled = true;
    try {
      await api('goal', {project: v.p.id, key: v.s.key, session: v.s.id}, 'stop');
      tell('Goal given up. The files stay as they are.');
    } catch (err) { stop.disabled = false; fail(err.message); }
    follow(v);
  });
  stop.disabled = running;
  if (running) stop.title = 'Stop the run first';
  line.append(stop);
  box.append(line);
}

// Tell a user who is looking elsewhere that Eve finished or needs them.
const ALERTS = 'eve-alerts';
const PAGE_TITLE = document.title;
const alertsOn = () => localStorage.getItem(ALERTS) === 'on' && globalThis.Notification?.permission === 'granted';
function alertUser(v, before, after) {
  if (!document.hidden || !before) return;
  const active = run => ['running', 'stopping'].includes(run?.state);
  let said = '';
  if (after.pending_question && after.pending_question.qid !== before.pending_question?.qid) said = 'Eve has a question for you';
  else if (after.pending_approval && after.pending_approval.qid !== before.pending_approval?.qid) said = 'Eve is waiting for your approval';
  else if (active(before) && !active(after)) said = after.state === 'completed' ? after.goal ? 'Eve needs your answer to go on' : 'Eve has finished' : 'Eve stopped before it was done';
  if (!said) return;
  document.title = '● ' + said;
  if (!alertsOn()) return;
  // Chat text stays out: a notification can show on a locked screen.
  const note = new Notification(said, {body: label(v.p), tag: 'eve-' + v.p.id + v.s.key});
  note.onclick = () => {
    window.focus(); note.close();
    const p = workspace.projects.find(p => p.id === v.p.id);
    if (p && !(view?.p.id === v.p.id && view.s.key === v.s.key)) select(p, v.s.key);
  };
}
document.addEventListener('visibilitychange', () => { if (!document.hidden) document.title = PAGE_TITLE; });
function alertSettings() {
  const row = element('div', null, 'setting-row');
  const about = element('div');
  const small = element('small');
  about.append(element('b', 'Tell me when Eve finishes or needs me'), small);
  const flip = button('', async () => {
    if (alertsOn()) localStorage.setItem(ALERTS, 'off');
    else if (await Notification.requestPermission() === 'granted') localStorage.setItem(ALERTS, 'on');
    draw();
  });
  const draw = () => {
    const blocked = !globalThis.Notification || Notification.permission === 'denied';
    flip.disabled = blocked;
    flip.textContent = alertsOn() ? 'Turn off' : 'Turn on';
    small.textContent = blocked ? 'Your browser blocks notifications from this page. The tab title still changes.'
      : alertsOn() ? 'On, while you are in another tab or window.' : 'Off. The tab title still changes.';
  };
  draw();
  row.append(about, flip);
  return row;
}

// Only the host's verified edit receipts establish authorship. Never
// reconstruct a historical patch from the current index or tool arguments.
function harness(v, op, text = '', extra = {}) {
  return api('harness', {project:v.p.id,key:v.s.key,session:v.s.id,op,...extra}, text);
}

function turnSettings(items) {
  const readTag = tag => {
    try { return JSON.parse(items.find(i=>i.tag===tag)?.text); } catch { return {}; }
  };
  const start = readTag('eve/harness-v0');
  const provider = readTag('eve/turn-provider-v0');
  const info = element('details',null,'turn-settings');
  const values = [start.agent,start.profile,provider.model,start.policy,start.mode].map(s=>s||'unknown');
  info.append(element('summary',values.join(' · ')),
    element('p', (start.project || 'Unknown project') + ' · ' + (provider.provider || 'Unknown provider')),
    element('p','Journal #' + items[0]?.event.sequence + '–' + items.at(-1)?.event.sequence),
    element('p','Offered tools · ' + (start.tools ?? 'unknown')));
  for (const {fact} of items) {
    if (fact?.kind==='call' && ['bash/run','tool/shell'].includes(fact.tool))
      info.append(element('p',[fact.status,fact.arguments,fact.reason].filter(Boolean).join(' · ')));
  }
  return info;
}

// Kept beyond the tab, so closing it does not lose what was lined up.
const queueKey=v=>keyFor('queued',v.p.id,v.s.key);
function queued(v) {return JSON.parse(localStorage.getItem(queueKey(v)) || '[]');}
function saveQueue(v,list) {
  if (list.length) localStorage.setItem(queueKey(v),JSON.stringify(list));
  else localStorage.removeItem(queueKey(v));
  if(v===view) renderQueue(v);
}
function renderQueue(v) {
  const box=$('queued'),list=queued(v);
  box.replaceChildren();
  box.hidden=!list.length;
  for(const [index,item] of list.entries()){
    const row=element('div',null,'line');
    row.append(element('span',(item.state || (item.goal ? 'Next goal' : 'Next'))+' · '+item.text,'meta'));
    // The list may have moved on in another tab: take out this message only.
    const same=(entry,i)=>item.id ? entry.id===item.id : i===index && entry.text===item.text;
    const remove=()=>saveQueue(v,queued(v).filter((entry,i)=>!same(entry,i)));
    row.append(button('Recall',()=>{
      if(input.value) {tell('Clear your composer before recalling a message.');return;}
      input.value=item.text;
      input.dispatchEvent(new Event('input'));
      remove();input.focus();
    }),button('Remove',remove));
    box.append(row);
  }
}
// Another tab changed the queue of the chat that is open here.
addEventListener('storage',event=>{
  if(view && (event.key===null || event.key===queueKey(view))) renderQueue(view);
});
function enqueue(){
  const v=view, text=input.value, list=queued(v);
  if(!text.trim() || bytes(text)>PROMPT_LIMIT || list.length>=8 || !isRunning(v)) return;
  list.push({id: crypto.randomUUID(), text, goal: nextIsGoal || undefined});
  nextIsGoal = false;
  saveQueue(v,list);
  input.value='';input.dispatchEvent(new Event('input'));
}
async function drainQueue(v) {
  if(v!==view || sending || policySave || !v.ready || v.run.state!=='completed' || dialog.open) return;
  const list=queued(v), item=list[0];
  if(!item || item.state) return;
  // Next in line waits until the open goal is met or given up.
  if (v.run.goal) return;
  // Assign an identity to older queue entries before sending. The current
  // queue must be re-read after the request because the user can remove or
  // edit another queued entry while the prompt is in flight.
  if (!item.id) {
    item.id = crypto.randomUUID();
    saveQueue(v, list);
  }
  sending=true; controls();
  try { await sendQueued(v, item.id); }
  catch(err) {fail(err.message);}
  finally {sending=false;controls();}
}
// Eve turned the message itself down before anything started, so there is no
// activity to check and sending it again unchanged cannot help.
const refused = err => err.status === 400 || err.status === 422;
// Something else is running, so nothing was started and the turn still comes.
const busy = err => err.status === 409;
// Sends one queued message, once: two tabs may be watching the same chat.
// True when it has to go on waiting: another tab may have sent the message
// before it after this one last looked.
async function sendQueued(v, id) {
  return navigator.locks.request(queueKey(v), async () => {
    const list = queued(v), item = list.find(entry => entry.id === id);
    if (!item || item.state) return false;
    item.state = 'Check journal before retry';
    saveQueue(v, list);
    let result;
    try {
      result = await api('prompt', {project: v.p.id, key: v.s.key, session: v.s.id, ...(item.goal ? {goal: '1'} : {})}, item.text);
    } catch (err) {
      const mark = state => saveQueue(v, queued(v).map(entry => entry.id === id ? {...entry, state} : entry));
      if (busy(err)) { mark(undefined); return true; }
      if (refused(err)) mark('Not sent');
      throw err;
    }
    sessionStorage.setItem(keyFor('last', v.p.id, v.s.key), item.text);
    saveQueue(v, queued(v).filter(entry => entry.id !== id));
    v.run = {run: result.run, state: 'running'};
    return false;
  });
}

// Chats at work that are not the open one: their dot, their queue and their
// alerts go on as if they were.
const elsewhere = new Map();
let elsewhereTimer = 0;
function watchElsewhere(p, s, run) {
  if (s.key === 'new' || s.id !== 'chat') return;
  elsewhere.set(JSON.stringify([p.id, s.key]), {p, s, run});
  if (!elsewhereTimer) elsewhereTimer = setTimeout(followElsewhere, 1500);
}
async function followElsewhere() {
  for (const [key, chat] of [...elsewhere]) {
    const {p, s} = chat;
    const open = () => view?.p.id === p.id && view.s.key === s.key;
    const gone = () => open() || elsewhere.get(key) !== chat;
    if (open()) { elsewhere.delete(key); continue; }
    try {
      const run = await api('run', {project: p.id, key: s.key, session: s.id});
      if (gone()) continue;
      alertUser(chat, chat.run, run);
      chat.run = run;
      const next = queued(chat)[0];
      if (run.state === 'completed' && !run.goal && next?.id && !next.state && await sendQueued(chat, next.id)) continue;
      if (gone()) continue;
      const state = chat.run.pending_approval || chat.run.pending_question ? 'waiting' : chat.run.state === 'completed' ? 'done' : chat.run.state;
      if (!isRunning(chat)) elsewhere.delete(key);
      if (prefs(p, s).state !== state) {
        save({...read('prefs', p.id, s.key), state}, 'prefs', p.id, s.key);
        if (view) rail();
      }
    } catch (err) {
      // Not listening for a moment is no reason to give a chat up, nor is
      // a queued message it would not take: that one is marked by now.
      if (err.status && !refused(err)) elsewhere.delete(key);
    }
  }
  elsewhereTimer = elsewhere.size ? setTimeout(followElsewhere, 1500) : 0;
}
$('steer-now').onclick=async()=>{
  const v=view,text=input.value;
  if(!text.trim() || !isRunning(v)) return;
  $('steer-now').disabled=true;
  try {
    await harness(v,'steer',text,{run:v.run.run,token:crypto.randomUUID()});
    if(view===v && input.value===text){
      input.value='';input.dispatchEvent(new Event('input'));
      notice('Steering queued for the next model round. Check the journal for delivery.');
    }
  } catch(err){fail(err.message);}
  finally {$('steer-now').disabled=false;}
};
$('queue-next').onclick=enqueue;

function renderEdits(card, items) {
  const paths = new Set();
  for (const {tag, text, event} of items) {
    if (tag !== 'eve/edit-receipt-v0') continue;
    let receipt;
    try { receipt = JSON.parse(text); } catch { continue; }
    const {path, before, after, call} = receipt || {};
    if (![path, before, after, call].every(s => typeof s === 'string' && s.length <= 4096) || !path || before === after) continue;
    paths.add(path);
    const lines = s => s ? s.replace(/\n$/, '').split('\n') : [];
    const oldLines = lines(before), newLines = lines(after);
    const block = element('details', null, 'edit-receipt');
    block.append(element('summary', `${path} · +${newLines.length} −${oldLines.length} · #${event.sequence}`),
      element('div', `Eve-authored · verified receipt · ${call} · excerpt, not whole file`, 'meta'),
      element('pre', [...oldLines.map(s => '- ' + s), ...newLines.map(s => '+ ' + s)].join('\n')));
    const owner=view;
    if (!isRunning(owner) && owner.s.id==='chat' && !owner.s.key.startsWith('.eve-chat-board-')) {
      const undo=button('Undo this applied edit',async()=>{
        if(owner!==view || isRunning(owner)) return;
        undo.disabled=true;
        try {
          const result=await harness(owner,'reverse',call);
          if(owner===view){dialog.close();owner.run={run:result.run,state:'running'};controls();follow(owner);}
        } catch(err){block.append(element('p',err.message));}
      });
      block.append(undo);
    }
    card.append(block);
  }
  card.append(element('div', (paths.size ? `Eve-authored files: ${paths.size}` : 'No Eve-authored edits recorded') + ' · User-authored and other effects unknown', 'meta'));
}

/**
 * The trace lens: one kind, one substring, applied inside the selected turn.
 *
 * Kept across turns on purpose — clicking through markers to compare two runs
 * should not make you retype the filter. The host applies it, so the panel can
 * never show a fact from another project, chat or session even if the client
 * asks with strange parameters.
 */
const traceLens = {kind: '', text: ''};
const TRACE_KINDS = [
  ['', 'All kinds'],
  ['tool', 'Tools'],
  ['output', 'Tool output'],
  ['call', 'Call details'],
  ['settled', 'Results'],
  ['approval', 'Approvals'],
  ['edit', 'Edits'],
  ['provider', 'Providers'],
  ['harness', 'Harness']
];

function traceDetail(fact) {
  if (fact.kind === 'edit') return `${fact.path} · ${fact.call}`;
  if (fact.kind === 'tool') return `${fact.tool} · admitted · ${fact.call} · ${fact.arguments || '{}'}`;
  if (fact.kind === 'output') return `${fact.call} · ${fact.output}`;
  if (fact.kind === 'settled') return `${fact.call} · ${fact.outcome}`;
  if (fact.kind === 'call') return [fact.tool, fact.call, fact.status, fact.took_ms + ' ms', fact.arguments, fact.reason].filter(Boolean).join(' · ');
  if (fact.kind === 'provider' && fact.category) return `${fact.provider} · ${fact.category} · ${fact.detail}`;
  if (fact.kind === 'provider') return `${fact.provider} · ${fact.model}`;
  if (fact.kind === 'harness') return [fact.event, fact.detail, fact.agent, fact.profile, fact.mode, fact.policy].filter(Boolean).join(' · ');
  if (fact.kind === 'approval') return [fact.decision, fact.tool, fact.scope, fact.detail].filter(Boolean).join(' · ');
  return fact.outcome || '';
}

// A filtered trace is still a trace: every visible frame keeps its sequence
// number, and the ones the lens hides are counted rather than dropped.
function tracePanel(card, turn) {
  const box = element('details', null, 'trace-facts');
  const summary = element('summary', 'Recorded trace · loading…');
  const bar = element('div', null, 'trace-filter');
  const kind = element('select', null, 'trace-kind');
  kind.setAttribute('aria-label', 'Filter trace by kind');
  for (const [value, labelText] of TRACE_KINDS) {
    const option = element('option', labelText);
    option.value = value;
    kind.append(option);
  }
  kind.value = traceLens.kind;
  const text = element('input', null, 'trace-text');
  text.type = 'search';
  text.placeholder = 'Filter this turn’s facts…';
  text.setAttribute('aria-label', 'Filter trace by text');
  text.value = traceLens.text;
  bar.append(kind, text);
  const count = element('div', null, 'trace-count');
  const rows = element('div', null, 'trace-rows');
  box.append(summary, bar, count, rows);
  // A lens you cannot see is a lens that looks broken: once one is set, the
  // frames it kept are already on screen when you move to another turn.
  box.open = Boolean(traceLens.kind || traceLens.text);
  card.insertBefore(box, card.children[card.children.length - 1]);

  const load = async () => {
    const query = {project: view.p.id, key: view.s.key, session: view.s.id};
    if (traceLens.kind) query.kind = traceLens.kind;
    const needle = traceLens.text.trim();
    if (needle) query.text = needle;
    try {
      const trace = await api('trace', query);
      const row = trace.turns?.find(item => item.sequence === turn.sequence);
      if (!box.isConnected) return;
      if (!row) {
        summary.textContent = 'Recorded trace · no records for this turn';
        count.textContent = '';
        rows.replaceChildren();
        return;
      }
      const total = row.matched + row.hidden;
      const filtered = Boolean(trace.filtered);
      summary.textContent = 'Recorded trace · ' + (filtered ? `${row.facts.length} of ${total} facts` : `${total} facts`)
        + (row.truncated ? ' · truncated' : '');
      const scope = `You #${turn.number}`;
      if (filtered && !row.facts.length) {
        count.textContent = `No facts in ${scope} match this filter · ${row.hidden} hidden by it`;
        count.append(button('Clear filter', () => {
          traceLens.kind = '';
          traceLens.text = '';
          kind.value = '';
          text.value = '';
          load();
        }));
      } else if (filtered) {
        count.textContent = `${row.facts.length} of ${total} facts in ${scope} · ${row.hidden} hidden by the filter`;
      } else {
        count.textContent = row.facts.length === total
          ? `${total} facts in ${scope}`
          : `${row.facts.length} of ${total} facts in ${scope} · ${total - row.facts.length} over the display bound`;
      }
      rows.replaceChildren();
      for (const fact of row.facts) {
        rows.append(element('div', `#${fact.sequence} · ${fact.kind || 'fact'} · ${traceDetail(fact)}`, 'meta trace-fact'));
      }
    } catch (err) {
      if (!box.isConnected) return;
      summary.textContent = 'Recorded trace · unavailable';
      count.textContent = '';
      rows.replaceChildren(element('div', err.message, 'meta'), button('Try again', load));
    }
  };

  kind.onchange = () => { traceLens.kind = kind.value; load(); };
  let pending = 0;
  text.oninput = () => {
    clearTimeout(pending);
    pending = setTimeout(() => { traceLens.text = text.value; load(); }, 220);
  };
  load();
}

// Keep a held approval live without rebuilding the trace or moving focus.
function refreshActivityApproval(v) {
  const slot = panel.querySelector('.activity-approval');
  if (!dialog.open || !slot) return;
  const last = v.turns.at(-1);
  const pending = v.run.pending_approval;
  const show = pending && (!slot.dataset.sequence ||
    (last?.sequence === Number(slot.dataset.sequence) && last.state === 'waiting'));
  const key = show ? JSON.stringify([pending, v.run.state, sessionPolicy(v), approvalBusy]) : '';
  if (slot.dataset.key === key) return;
  slot.dataset.key = key;
  slot.replaceChildren();
  if (show) renderApprovalCard(slot, v, false);
}

function turnRecovery(card, v, items) {
  const failed = items.find(item => item.fact?.phase === 'FAILED');
  if (!failed) return;
  const prompt = items[0];
  const actions = element('div', null, 'actions');
  const partial = v.run.state === 'partial' && prompt.event.sequence > (v.run.event_start ?? 0)
    && failed.event.sequence <= v.run.event_end;
  card.append(element('div', partial ? failureMessage(v.run) : 'Failed turn', 'meta'));
  if (prompt.tag === 'eve/chat-user-v0' && prompt.text && !input.disabled && bytes(prompt.text) <= PROMPT_LIMIT) {
    const restore = retry => {
      if (view !== v || sending || isRunning(v) || !v.ready || input.value) return;
      if (!insert(prompt.text)) return;
      if (retry && !$('send').disabled) $('composer').requestSubmit();
    };
    const load = button('Restore prompt', () => restore(false));
    const retry = button('Retry prompt', () => restore(true));
    load.disabled = retry.disabled = Boolean(input.value) || isRunning(v) || !v.ready;
    actions.append(load, retry);
    card.append(element('div', input.value ? 'Save or clear your draft before restoring or retrying.' :
      'Retry sends this prompt as a new turn. Earlier changes remain.', 'meta'));
  }
  if (!direct(v.p)) {
    const branch = button('Branch here', () => {
      if (view !== v || sending || isRunning(v)) return;
      dialog.close();
      branchAt(v, failed.event.sequence);
    });
    branch.disabled = sending || isRunning(v);
    actions.append(branch);
  }
  card.append(actions);
}

function inspect(tools, selectedTurn = null) {
  openSettings(tools ? 'tools' : 'journal', selectedTurn ? 'Activity · You #' + selectedTurn.number : tools ? 'Tools & approvals' : 'Activity');
  if (tools) {
    const curPolicy = sessionPolicy(view);
    const meta = policyMeta(curPolicy);
    const policyCard = element('div', null, 'card policy-card');
    const pHead = element('div', null, 'line');
    pHead.append(element('b', 'Tool execution policy'), element('span', meta.fullLabel, 'pill policy-label'));
    policyCard.append(pHead, element('div', meta.desc, 'meta'));
    if (isRunning(view)) policyCard.append(element('p', view.run.next_policy
      ? 'Next turn · ' + policyMeta(view.run.next_policy).shortLabel
      : 'Changing to Ask or Deny stops this run. Enabling YOLO approves the current request and applies to future turns.'));
    if (['new', 'chat'].includes(view.s.id)) {
      const opts = element('div', null, 'policy-options');
      for (const [code, labelText] of [
        ['allow-explicit', 'YOLO · Allow tools'],
        ['ask', 'Ask before tools'],
        ['deny', 'Deny tools']
      ]) {
        const b = button(labelText, () => applySessionPolicy(view, code));
        if (curPolicy === code) b.className = 'selected';
        b.disabled = approvalBusy || sending || view.run.state === 'stopping';
        opts.append(b);
      }
      policyCard.append(opts);
    }
    policyCard.append(element('div', 'Profile default: ' + policyMeta(profilePolicy()).shortLabel + ' · Current session: ' + policyMeta(sessionPolicy(view)).shortLabel, 'meta policy-context'));
    const target = view, next = profilePolicy();
    const canApply = () => view === target && target.ready && target.s.id === 'chat' &&
      target.s.key !== 'new' && !isRunning(target) && !target.run.pending_approval &&
      !sending && !approvalBusy && curPolicy !== next &&
      sessionPolicy(target) === curPolicy && profilePolicy() === next;
    if (canApply()) {
      policyCard.append(button('Apply policy to this chat · ' + meta.shortLabel + ' → ' + policyMeta(next).shortLabel,
        () => { if (canApply()) applySessionPolicy(target, next, curPolicy); }));
    }
    policyCard.append(element('div', 'Tools run with your account permissions and may change files outside this project.', 'meta'));
    panel.append(policyCard);

    if (view.run?.pending_approval) renderApprovalCard(panel, view, false);
    panel.append(button('Default for new chats', openSetupWizard), button('View activity →', () => inspect(false)));
    return;
  }
  const approval = element('div', null, 'activity-approval');
  if (selectedTurn) approval.dataset.sequence = selectedTurn.sequence;
  panel.append(approval);
  refreshActivityApproval(view);
  const selectedIndex = selectedTurn ? view.turns.indexOf(selectedTurn) : -1;
  const startSequence = selectedTurn?.sequence || 0;
  const nextSequence = selectedIndex >= 0 ? (view.turns[selectedIndex + 1]?.sequence || Number.MAX_SAFE_INTEGER) : Number.MAX_SAFE_INTEGER;
  const scopedItems = selectedTurn ? view.items.filter(item => item.event.sequence >= startSequence && item.event.sequence < nextSequence) : view.items;
  if (selectedTurn) {
    const turnCard = element('div', null, 'card turn-trace-header');
    turnCard.append(element('div', 'You #' + selectedTurn.number, 'line'));
    turnCard.append(element('p', selectedTurn.text || 'Prompt text unavailable', 'meta'));
    turnCard.append(element('div', scopedItems.length + ' journal records · ' + (scopedItems.filter(item => item.event.call).length || 0) + ' tool records', 'meta'));
    turnCard.append(button('Workers & tasks', () => openBoard(selectedTurn)));
    turnRecovery(turnCard, view, scopedItems);
    turnCard.append(turnSettings(scopedItems));
    renderEdits(turnCard, scopedItems);
    // Prefer the journal-backed trace projection for historical attribution;
    // the live Activity stream remains a bounded display fallback.
    tracePanel(turnCard, selectedTurn);
    const owner = view;
    turnCard.append(button('Current unstaged diff · all authors', async () => {
      try {
        const diff = await api('changes', {project: owner.p.id, view: 'unstaged'});
        if (owner === view && turnCard.isConnected && dialog.open) artifact(diff.text, 'diff', 'Current unstaged changes · all authors');
      } catch (err) { turnCard.append(element('p', err.message)); }
    }));
    panel.append(turnCard);
  }
  if (selectedTurn && !scopedItems.length) panel.append(element('p', 'No recorded activity for this turn yet.'));
  if (!selectedTurn && (composerState(view) === 'failed' || view.phase === 'FAILED')) {
    const failure = element('div', failureMessage(view.run), 'card provider-error');
    const acts = element('div', null, 'actions');
    const last = sessionStorage.getItem(keyFor('last', view.p.id, view.s.key));
    if (last && !input.value) acts.append(button('Restore prompt', () => insert(last)));
    acts.append(button(view.run.category === 'policy_save' ? 'Open policy' : 'Open models',
      () => (view.run.category === 'policy_save' ? inspect(true) : openModelPicker())));
    failure.append(acts);
    panel.append(failure);
  }
  if (!view.items.length) panel.append(element('p', 'No activity yet.'));
  const newest = [...scopedItems].reverse();
  for (const item of newest) if (!bookkeeping(item)) panel.append(activity(item, true));
  const kept = newest.filter(bookkeeping);
  if (kept.length) {
    const fold = element('details', null, 'bookkeeping');
    fold.append(element('summary', 'Bookkeeping · ' + kept.length + (kept.length === 1 ? ' record' : ' records')));
    for (const item of kept) fold.append(activity(item, true));
    panel.append(fold);
  }
}
$('journal').onclick = () => { toggleMoreMenu(false); inspect(false); };
$('tools').onclick = () => { toggleMoreMenu(false); inspect(true); };
function boardRecord(task) {
  const parts = [`Revision ${task.revision}`, `attempt ${task.attempt}`, task.state];
  if (task.child_key) parts.push(`${task.child_key} / ${task.child_session}`);
  if (task.event_end) parts.push(`Events (${task.event_start}, ${task.event_end}]`);
  parts.push(task.evidence ? `Evidence #${task.evidence}` : 'No evidence recorded');
  if (task.reason) parts.push(task.reason);
  if (task.rationale) parts.push('Rationale: ' + task.rationale);
  return element('p', parts.join(' · '), 'meta');
}

function boardField(parent, name, title, options) {
  const label = element('label', title + ' ');
  const field = element(options ? 'select' : 'input');
  field.name = name;
  field.required = true;
  if (options) {
    for (const [value, text] of options) field.add(new Option(text, value));
  } else {
    field.type = 'text';
    field.maxLength = 3000;
  }
  label.append(field);
  parent.append(label);
  return field;
}

function boardTask(task, writable, request, project) {
  const {id, revision, attempt, state} = task;
  const card = element('div', null, 'card board-task');
  card.dataset.task = id;
  card.dataset.state = state;
  card.tabIndex = -1;
  card.append(element('b', `Task #${id} · ${state} · ${task.brief}`),
    element('p', `Prompt event #${task.turn} · Gate: ${task.gate}`),
    element('p', 'Acceptance criteria: ' + task.criteria), boardRecord(task));
  const history = element('details');
  history.append(element('summary', 'Evidence & history'));
  for (const row of task.history) history.append(boardRecord(row));
  if (task.child_key) {
    const facts = element('div', null, 'board-facts');
    const inspect = button('Inspect worker journal', async () => {
      inspect.disabled = true;
      try {
        const trace = await api('trace', {project:project.id, key:task.child_key, session:task.child_session});
        facts.replaceChildren();
        for (const turn of trace.turns) {
          if (turn.sequence <= task.event_start || (task.event_end && turn.sequence > task.event_end)) continue;
          facts.append(element('p', '#' + turn.sequence + ' · ' + turn.prompt));
          for (const fact of turn.facts) {
            facts.append(element('p', '#' + fact.sequence + ' · ' + fact.kind + ' · ' + traceDetail(fact), 'meta'));
          }
          if (turn.truncated) facts.append(element('p','Some facts were omitted.'));
        }
        if (!facts.childElementCount) facts.append(element('p','No recent trace for this attempt.'));
        if (trace.truncated) facts.append(element('p','Earlier turns omitted.'));
      } catch (err) { facts.textContent = err.message; }
      finally { inspect.disabled = false; }
    });
    history.append(inspect, facts);
  }
  card.append(history);
  if (!writable) return card;
  const actions = element('div', null, 'actions');
  const apply = (action, extra) => request({action, id, revision, attempt, ...extra});
  if (task.approval) {
    const {run, question} = task.approval;
    card.dataset.pending = 'true';
    renderApprovalCard(card, {p:project, run:{pending_approval:question}}, false,
      decision => apply('answer', {run, qid:question.qid, decision}));
  }
  if (state === 'queued') {
    const brief=boardField(card, 'task-brief', 'Brief');
    const criteria=boardField(card, 'task-criteria', 'Acceptance criteria');
    const gate=boardField(card, 'task-gate', 'Review gate', [['human','Human'], ['none','None'], ['tests','Tests'], ['diff','Diff']]);
    brief.value=task.brief; criteria.value=task.criteria; gate.value=task.gate;
    actions.append(button('Save task', () => apply('edit', {
      brief: brief.value.trim(), criteria: criteria.value.trim(), gate: gate.value
    })), button('Disable', () => apply('disable')), button('Cancel', () => apply('cancel')), button('Start', () => apply('start')));
  }
  if (state === 'disabled') actions.append(button('Enable', () => apply('enable')), button('Run now', () => apply('run-now')), button('Cancel', () => apply('cancel')));
  if (state === 'cancelled') actions.append(button('Run now', () => apply('run-now')));
  if (state === 'running') actions.append(button('Pause', () => apply('pause')), button('Stop', () => apply('stop')));
  if (state === 'interrupted' || state === 'paused') {
    card.append(element('p','Effects unknown. Check the worker journal and current files before resuming.'));
    const review=button('Inspect current changes',async()=>{
      try {
        const diff=await api('changes',{project:view.p.id,view:'unstaged'});
        card.append(element('pre',diff.text || 'No unstaged diff. Check untracked and staged files separately.'));
      } catch(err){card.append(element('p',err.message));}
    });
    actions.append(review,button('Resume', () => apply('resume')));
  }
  if (['failed', 'interrupted', 'blocked', 'rejected', 'partial'].includes(state)) {
    actions.append(button('Retry', () => apply('retry')));
  }
  if (state === 'review') {
    const rationale = boardField(card, 'rationale', 'Review rationale');
    for (const verdict of ['Approve', 'Reject']) {
      actions.append(button(verdict, () => {
        rationale.value = rationale.value.trim();
        if (rationale.reportValidity()) apply('review', {verdict: verdict.toLowerCase(), rationale: rationale.value});
      }));
    }
  }
  if (actions.childElementCount) card.append(actions);
  return card;
}

$('about').onclick = () => openAbout();

/**
 * About: what this is, which build, and where the rest lives.
 *
 * The row that matters is the folder: a session runs with the operator's
 * own authority in one directory, so naming it here is the honest answer
 * to "what am I actually talking to?". Everything else is a link, because
 * a stale copy of the docs inline would be worse than none.
 */
function openAbout() {
  toggleMoreMenu(false);
  openSettings('about', 'About');
  const v = view;
  const rows = [
    ['Version', workspace.version || 'development build'],
    ['Folder', v.p.root],
    ['Journal', v.s.key === 'new' ? 'not created until the first message' : v.s.key],
    ['Model', resolvedActiveModel(v).label],
    ['Runs', workspace.demo ? 'demo mode (local echo, no provider called)' : 'local · your provider, your key'],
    ['Context', '/recall reads the whole session · --context summary compresses · --baseline compares'],
    ['Storage', 'every journal, artifact and profile stays on this machine'],
    ['License', 'MIT']
  ];
  const list = element('dl', null, 'about-rows');
  for (const [term, value] of rows) {
    list.append(element('dt', term), element('dd', value));
  }
  panel.append(
    element('p', 'Eve is a local coding harness: a durable journal per chat, tools that run on your approval policy, and a browser companion that ships in the binary. When a session grows long, the memory policy is yours to name — read all of it, compress it on purpose, or compare the two.', 'about-lede'),
    list,
    element('p', 'Tools run with your own authority in the folder above. There is no sandbox and no telemetry: nothing leaves this machine except the model calls you configure.', 'meta')
  );
  const links = element('div', null, 'actions');
  for (const [label, href] of [
    ['Source & issues', 'https://github.com/DraconDev/eve'],
    ['Documentation', 'https://github.com/DraconDev/eve/blob/main/docs/README.md'],
    ['How recall works', 'https://github.com/DraconDev/eve#recall']
  ]) {
    const a = element('a', label, 'about-link');
    a.href = href;
    a.rel = 'noreferrer noopener';
    a.target = '_blank';
    links.append(a);
  }
  panel.append(links, element('h3', 'Keyboard'),
    element('p', 'Enter / Ctrl+Enter to send · Shift+Enter for a new line · Ctrl/⌘+K to search · Esc to close panes'));
}

$('board').onclick = () => openBoard();
function openBoard(selectedTurn) {
  toggleMoreMenu(false);
  const v = view;
  const query = {project: v.p.id, key: v.s.key, session: v.s.id};
  openSettings('board', 'Workers & tasks');
  const refresh = button('Refresh board', () => request());
  const status = element('p');
  status.setAttribute('role', 'status');
  const list = element('div');
  const approval = element('div', null, 'activity-approval');
  panel.append(element('p', 'Durable handoff journal · ' + label(v.p, v.s) + ' · ' + v.s.key, 'meta'), approval, refresh, status);
  refreshActivityApproval(v);
  const toolbar = element('div', null, 'board-toolbar');
  const search = element('input');
  search.type = 'search';
  search.placeholder = 'Find tasks or workers…';
  search.setAttribute('aria-label', 'Find tasks or workers');
  const filter = element('select');
  filter.setAttribute('aria-label', 'Filter by state');
  const count = element('span', '', 'meta');
  count.setAttribute('role','status');
  const visible = () => [...list.querySelectorAll('[data-state]:not([hidden])')];
  function narrow() {
    const term = search.value.trim().toLowerCase();
    for (const row of list.querySelectorAll('[data-state]')) {
      const match = filter.value === 'approval' ? row.dataset.pending :
        !filter.value || row.dataset.state === filter.value;
      row.hidden = !match || !row.dataset.search.includes(term);
    }
    count.textContent = visible().length + ' matching';
  }
  search.oninput = filter.onchange = narrow;
  search.onkeydown = e => {
    if (['Enter','ArrowDown'].includes(e.key)) {
      e.preventDefault();
      visible()[0]?.querySelector('summary')?.focus();
    }
  };
  list.onkeydown = e => {
    if (!e.target.matches('summary')) return;
    const rows = visible();
    const index = rows.indexOf(e.target.closest('[data-state]'));
    const next = {ArrowUp:index-1, ArrowDown:index+1, Home:0, End:rows.length-1}[e.key];
    if (next === undefined) return;
    e.preventDefault();
    if (next < 0) search.focus();
    else rows[next]?.querySelector('summary')?.focus();
  };
  toolbar.append(search,filter,count);
  panel.append(toolbar);
  // Only ordinary user notes are valid parent events, not steering messages.
  const prompts = new Set(v.items.filter(i => i.tag === 'eve/chat-user-v0').map(i => i.event.sequence));
  const turns = v.turns.filter(t => t.sequence && prompts.has(t.sequence));
  const writable = query.session === 'chat' && !direct(v.p) && !query.key.startsWith('.eve-chat-board-');
  const form = element('form', null, 'profile-form');
  const creator = element('details', null, 'card board-create');
  if (!turns.length) {
    panel.append(element('p', 'No prompt turn yet. Send a message in a regular chat first.'));
  } else if (!writable) {
    panel.append(element('p', 'Select a regular chat to create tasks.'));
  } else {
    const turn = boardField(form, 'turn', 'Linked prompt', turns.map(t => [t.sequence, `You #${t.number} · ${t.text}`]));
    const current = selectedTurn || turns.find(t => t.mark === v.mapCurrent) || turns.at(-1);
    turn.value = String(current.sequence);
    if (!turn.value) turn.add(new Option('Select a prompt (steering cannot be linked)', '', true, true), 0);
    boardField(form, 'brief', 'Brief');
    boardField(form, 'criteria', 'Acceptance criteria');
    boardField(form, 'gate', 'Review gate', [['human','Human'], ['none','None'], ['tests','Tests'], ['diff','Diff']]);
    form.append(element('button', 'Create task', 'primary'));
    form.onsubmit = e => {
      e.preventDefault();
      request({...Object.fromEntries(new FormData(form)), action: 'create', turn: Number(turn.value)});
    };
    creator.append(element('summary', 'Create a task · queued until you start it'), form);
    creator.open = Boolean(selectedTurn);
    panel.append(creator);
  }
  panel.append(list);
  let settled = false;
  async function request(body) {
    if (refresh.disabled || view !== v) return;
    refresh.disabled = form.inert = list.inert = true;
    status.textContent = body ? 'Saving…' : 'Loading…';
    try {
      const board = await api('board', query, JSON.stringify(body));
      if (!list.isConnected || view !== v) return;
      const previous = new Map([...list.querySelectorAll('.board-task')].map(row=>[row.dataset.task,row]));
      list.replaceChildren();
      if (body?.action === 'create') {
        form.elements.brief.value = form.elements.criteria.value = '';
      }
      for (const task of board.tasks) {
        const prior = previous.get(String(task.id));
        const version = JSON.stringify([task.revision, task.state, task.approval, task.reason]);
        // Preserve drafts and open evidence when a different worker changes.
        const row = prior?.dataset.version === version ? prior : boardTask(task, writable, request, v.p);
        row.dataset.version = version;
        row.dataset.search = [task.id,task.brief,task.criteria,task.reason,task.child_key,task.state].join(' ').toLowerCase();
        list.append(row);
      }
      const goal = board.goals;
      const goalCard = element('div', null, 'card supervisor-goal');
      goalCard.append(element('b', 'Goal supervision'));
      if (!goal || !goal.present) {
        goalCard.append(element('p', 'No active goal is recorded for this chat.', 'meta'));
      } else if (goal.state === 'unavailable') {
        goalCard.append(element('p', goal.reason || 'Goal journal unavailable or corrupt', 'meta'));
      } else if (goal.state === 'active') {
        goalCard.append(element('p', `${goal.goal} · ${goal.percent}% · ${goal.objective}`));
        if (goal.current) goalCard.append(element('p', 'Current: ' + goal.current, 'meta'));
        if (goal.next) goalCard.append(element('p', 'Next: ' + goal.next, 'meta'));
        if (goal.checkpoint) goalCard.append(element('p', 'Checkpoint: ' + goal.checkpoint, 'meta'));
        goalCard.append(button('View goal evidence', () => inspect(false)));
      } else {
        goalCard.append(element('p', `Goal ${goal.state}`, 'meta'));
        goalCard.append(button('View goal journal', () => inspect(false)));
      }
      // Work first. An absent goal is a footnote; a recorded one leads.
      if (goal?.present) list.prepend(goalCard);
      if (!settled && !board.tasks.length) creator.open = true;
      settled = true;
      list.append(element('h3', 'Worker handoffs'));
      if (!board.workers.length) list.append(element('p', 'No worker tasks recorded for this session.'));
      for (const worker of board.workers) {
        const card = element('div', null, 'card worker-card');
        card.dataset.state = worker.state;
        card.dataset.search = [worker.child_session,worker.summary,worker.reason,worker.state].join(' ').toLowerCase();
        card.append(element('div', worker.child_session + ' · ' + worker.state, 'line'));
        if (worker.summary) card.append(element('p', worker.summary));
        if (worker.reason) card.append(element('p', worker.reason, 'meta'));
        card.append(element('div', 'Review: ' + worker.review + ' · output: ' + worker.output_bytes + ' bytes', 'meta'));
        const evidence = element('details');
        evidence.append(element('summary','Handoff evidence'),
          element('p', 'Journal only · This host has no live control handle for this worker.', 'meta'),
          element('p', worker.summary || worker.reason || 'No summary recorded.'),
          button('View parent evidence', () => inspect(false)));
        card.append(evidence);
        list.append(card);
      }
      if (!goal?.present) list.append(goalCard);
      const selected = filter.value;
      const states = new Set([...board.tasks,...board.workers].map(row=>row.state));
      const waiting = board.tasks.filter(task=>task.approval).length;
      filter.replaceChildren(new Option('All states',''), new Option('Needs approval','approval'),
        ...[...states].sort().map(state=>new Option(state,state)));
      if (states.has(selected) || (selected === 'approval' && waiting)) filter.value = selected;
      toolbar.hidden = !states.size;
      narrow();
      status.textContent = `${board.tasks.length} durable tasks · ${waiting} awaiting approval · Refresh for worker updates.`;
      if (waiting) status.append(button('Find approval', () => {
        filter.value = 'approval';
        search.value = '';
        narrow();
        visible()[0]?.focus();
      }));
      form.inert = list.inert = false;
      if (body?.id) list.querySelector('[data-task="'+body.id+'"]:not([hidden])')?.focus();
    } catch (err) {
      status.textContent = `${err.message}. Board may be stale. Refresh before retrying.`;
    } finally {
      refresh.disabled = false;
    }
  }
  request();
}
function composerMenuItems() {
  return Array.from($('more-menu').querySelectorAll('button:enabled'))
    .filter(item => !item.closest('[hidden]'));
}
$('more').onclick = () => {
  toggleMoreMenu();
  if (!$('more-menu').hidden) composerMenuItems()[0]?.focus({preventScroll:true});
};
$('more-menu').onkeydown = e => {
  if (!['ArrowUp', 'ArrowDown', 'End', 'Home'].includes(e.key)) return;
  e.preventDefault();
  const items = composerMenuItems();
  if (!items.length) return;
  const index = items.indexOf(document.activeElement);
  items[e.key === 'Home' ? 0 : e.key === 'End' ? items.length - 1 :
    (index + (e.key === 'ArrowUp' ? -1 : 1) + items.length) % items.length].focus();
};
$('more-menu').onfocusout = e => {
  if (e.relatedTarget && e.relatedTarget !== $('more') && !$('more-menu').contains(e.relatedTarget)) toggleMoreMenu(false);
};


async function fixturePanel(parent, project) {
  const box = element('section', null, 'card fixture');
  const state = element('p');
  state.setAttribute('role', 'status');
  const actions = element('div', null, 'actions');
  const output = element('pre');
  let selected = '';
  async function update(action, size = {}) {
    actions.inert = true;
    try {
      const result = await api('fixture', {project, id:selected, ...size}, action);
      if (!result.registered || !parent.isConnected) return;
      selected = result.id;
      const running = result.state === 'running';
      state.textContent = result.state + (result.state === 'idle' ? '' : ' · effects unknown') +
        (result.truncated ? ' · output truncated' : '');
      output.hidden = !result.output;
      output.textContent = result.output;
      actions.replaceChildren(button('Refresh fixture', () => update()));
      if (running) {
        actions.append(button('Resize to 100 × 32', () => update('resize', {cols:100,rows:32})),
          button('Stop fixture', () => update('stop')));
      } else {
        actions.append(button('Start inert fixture', () => update('start-inert-v0')));
      }
      if (!box.isConnected) {
        box.append(element('b', 'Adapter · ' + result.profile),
          element('p', result.directory, 'meta'), element('p', result.warning, 'truth-banner warn'),
          element('p', 'Fixed PTY test only. No prompt input or provider credentials. Stops after 30 seconds idle.', 'meta'),
          state, actions, output);
        parent.append(box);
      }
    } catch (err) {
      if (err.status !== 404) {
        state.textContent = err.message;
        if (!box.isConnected) parent.append(state);
      }
    } finally { actions.inert = false; }
  }
  await update();
}

// Tool servers are programs saved once and turned on per project. The
// browser relay is the one most people want, so it is said in those words.
async function openServers() {
  const v = view;
  openSettings('servers', 'Browser & tool servers');
  const title = $('panel-title');
  const here = () => dialog.open && title.textContent === 'Browser & tool servers' && view === v;
  const isBrowser = s => s.offered.includes('chrome_tab') && s.offered.includes('chrome_snapshot');
  const problem = element('p', '', 'warn');
  problem.setAttribute('role', 'alert');
  const query = {project: v.p.id};
  const change = async (from, busy, request) => {
    const was = from.textContent;
    from.disabled = true;
    from.textContent = busy;
    problem.textContent = '';
    try {
      const data = await api('servers', query, JSON.stringify(request));
      if (here()) draw(data);
    } catch (err) {
      from.disabled = false;
      from.textContent = was;
      problem.textContent = err.name === 'TimeoutError' ? 'The server took too long to start.' : err.message;
    }
  };
  const chooser = s => {
    const box = element('details', null, 'server-tools');
    box.append(element('summary', s.used.length === s.offered.length ? 'All ' + s.offered.length + ' tools in use' : s.used.length + ' of ' + s.offered.length + ' tools in use'));
    box.append(element('p', 'Every tool in use is described to the model with each message, so fewer is quicker and cheaper.', 'meta'));
    const grid = element('div', null, 'server-tool-grid');
    const used = new Set(s.used);
    for (const name of s.offered) {
      const line = element('label');
      const tick = element('input');
      tick.type = 'checkbox';
      tick.value = name;
      tick.checked = used.has(name);
      line.append(tick, element('span', name));
      grid.append(line);
    }
    const save = button('Save choice', () => change(save, 'Saving…', {op: 'choose', name: s.name, choice: 'chosen',
      tools: [...grid.querySelectorAll('input:checked')].map(tick => tick.value)}));
    const usual = button('Usual choice', () => change(usual, 'Saving…', {op: 'choose', name: s.name, choice: 'usual'}));
    const actions = element('div', null, 'actions');
    actions.append(save, usual);
    box.append(grid, actions);
    return box;
  };
  const draw = data => {
    panel.replaceChildren(
      element('p', 'Tool servers are separate programs that give Eve more tools, such as control of your own browser. They run with your permissions, and each one stays off until you turn it on for a project.'),
      problem);
    panel.append(element('h3', 'Saved'));
    if (!data.servers.length) panel.append(element('p', data.found.length ? 'None yet. Eve found one you already use below.' : 'None yet.'));
    for (const s of data.servers) {
      const row = element('div', null, 'setting-row');
      const about = element('div');
      about.append(element('b', s.name), element('small', (isBrowser(s) ? 'Controls your browser, signed in as you · ' : '') + (s.on ? 'On in this project' : 'Off in this project')));
      const flip = button(s.on ? 'Turn off' : 'Turn on', () => change(flip, s.on ? 'Turning off…' : 'Starting…', {op: s.on ? 'off' : 'on', name: s.name}),
        (s.on ? 'Turn off ' : 'Turn on ') + s.name);
      const drop = button('Remove', () => {
        if (drop.dataset.sure) return change(drop, 'Removing…', {op: 'remove', name: s.name});
        drop.dataset.sure = '1';
        drop.textContent = 'Remove everywhere?';
      }, 'Remove ' + s.name);
      row.append(element('span', s.on ? 'On' : 'Off', s.on ? 'pill ok' : 'pill'), about, flip, drop);
      panel.append(row, chooser(s));
    }
    if (data.found.length) {
      panel.append(element('h3', 'Found in Pi'));
      for (const f of data.found) {
        const row = element('div', null, 'setting-row');
        const about = element('div');
        about.append(element('b', f.name), element('small', f.blocked ? 'Eve cannot use it: ' + f.blocked : 'Copies its command. Pi keeps its own setup.'));
        row.append(about);
        if (!f.blocked) {
          const use = button('Use in this project', () => change(use, 'Starting…', {op: 'import', name: f.name}), 'Use ' + f.name + ' in this project');
          row.append(use);
        }
        panel.append(row);
      }
    }
    const form = element('details', null, 'server-add');
    form.append(element('summary', 'Add another server'));
    const field = (text, hint) => {
      const wrap = element('label', text, 'field');
      const box = element('input');
      box.type = 'text';
      box.placeholder = hint;
      box.spellcheck = false;
      wrap.append(box);
      form.append(wrap);
      return box;
    };
    const name = field('Name', 'my-server');
    const line = field('Command, starting with the full path of the program', '/usr/bin/node /home/me/server.mjs');
    const add = button('Add and turn on', () => {
      const words = (line.value.match(/"[^"]*"|\S+/g) || []).map(word => word.replace(/^"(.*)"$/, '$1'));
      if (!name.value.trim() || !words.length) { problem.textContent = 'Give the server a name and a command.'; return; }
      change(add, 'Starting…', {op: 'add', name: name.value.trim(), program: words[0], args: words.slice(1)});
    });
    form.append(add);
    panel.append(form);
  };
  panel.append(element('p', 'Loading tool servers…'));
  try {
    const data = await api('servers', query);
    if (here()) draw(data);
  } catch (err) {
    if (here()) panel.replaceChildren(element('p', err.message));
  }
}
$('servers').onclick = openServers;

async function openExtensions() {
  const {p, s} = view;
  openSettings('extensions', 'Extensions');
  const content = element('div');
  panel.append(content);
  content.append(element('p', 'Loading declared contributions…'));
  try {
    const data = await api('extensions', {project: p.id, key: s.key, session: s.id});
    const agents = await api('agents', {project: p.id, key: s.key, session: s.id});
    content.replaceChildren(
      element('p', 'Schema ' + data.schema + ' v' + data.version + ' · trust ' + data.trust + ' · host renders validated text only (no custom HTML or scripts).')
    );
    content.append(element('h3', 'Agent command center'));
    fixturePanel(content, p.id);
    content.append(element('p', 'Inventory only. Eve has not launched or authorized any external CLI. Profiles will select an agent in a later control-plane step.', 'meta'));
    const found = agents.agents || [];
    // One reason shared by every agent is said once, not once per row.
    const shared = found.length > 1 && found.every(a => a.reason && a.reason === found[0].reason) ? found[0].reason : '';
    if (shared) content.append(element('p', shared, 'meta'));
    const list = element('div', null, 'card agent-list');
    for (const agent of found) {
      const row = element('div', null, 'agent-row');
      const unchecked = !agent.available && /^Discovery off/.test(agent.reason || '');
      row.append(element('b', agent.name), element('span', `${agent.scope} · ${agent.kind}`, 'meta'));
      if (agent.reason && !shared) row.append(element('span', agent.reason, 'agent-reason'));
      row.append(element('span', agent.available ? 'Detected' : unchecked ? 'Not checked' : 'Unavailable',
        agent.available ? 'pill ok' : unchecked ? 'pill' : 'pill off'));
      list.append(row);
    }
    if (found.length) content.append(list);
    if (!data.items.length) {
      content.append(element('p', 'No contributions registered for this project.'));
      return;
    }
    for (const item of data.items) {
      const card = element('div', null, 'card');
      const top = element('div', null, 'line');
      top.append(element('b', item.title || item.id));
      const badge = element('span', item.available ? 'Available' : 'Unavailable', item.available ? 'pill ok' : 'pill off');
      top.append(badge);
      card.append(
        top,
        element('div', 'Owner: ' + item.owner + ' · Kind: ' + item.kind + ' · Capability: ' + item.capability, 'meta')
      );
      if (item.available) {
        if (item.body) card.append(element('pre', item.body));
      } else {
        card.append(element('p', item.reason || 'Unavailable in this surface'));
      }
      content.append(card);
    }
  } catch (err) {
    content.replaceChildren(element('p', err.message));
  }
}
$('extensions').onclick = () => { toggleMoreMenu(false); openExtensions(); };

async function refreshContribStrip(v) {
  const strip = $('contrib-strip');
  try {
    const data = await api('extensions', {project: v.p.id, key: v.s.key, session: v.s.id});
    if (view !== v) return;
    strip.replaceChildren();
    const badges = data.items.filter(item => item.kind === 'status-item');
    for (const item of badges.slice(0, 4)) {
      strip.append(element('span', item.available ? item.title : item.title + ' (unavailable)', item.available ? 'pill ok' : 'pill off'));
    }
    strip.hidden = !strip.childElementCount;
  } catch {
    if (view === v) strip.hidden = true;
  }
}

async function branchAt(v, seq) {
  if (sending) return;
  sending = true; controls(); notice('Creating branch…');
  try {
    const res = await api('branch', {project: v.p.id, key: v.s.key, session: v.s.id, upto: String(seq)}, '');
    await load({project: v.p.id, session: res.key}, 'pushState');
    if (view) {
      view.flash = 'Branched through #' + res.upto + ' · source unchanged';
      showState(view);
    }
  } catch (err) {
    fail(err.message);
  } finally {
    sending = false; controls();
  }
}

let openMessageMenu = null;
function closeMessageMenu() {
  if (!openMessageMenu) return;
  openMessageMenu.menu.hidden = true;
  openMessageMenu.trigger.setAttribute('aria-expanded', 'false');
  openMessageMenu = null;
}
document.addEventListener('click', closeMessageMenu);
document.addEventListener('keydown', event => {
  if (event.key === 'Escape') closeMessageMenu();
});

/**
 * One ⋯ per message, holding every action that used to be its own row.
 *
 * The control rides the marker row the message already has, so adding an
 * action never adds a line above the conversation.
 */
function messageMenu(entries, label) {
  const wrap = element('span', null, 'msg-more');
  const trigger = button('', null, label || 'Message actions');
  trigger.classList.add('msg-more-trigger');
  trigger.setAttribute('aria-haspopup', 'menu');
  trigger.setAttribute('aria-expanded', 'false');
  trigger.append(svgEl('0 0 20 20', 15, 15, [
    {d: 'M10 4v.01M10 10v.01M10 16v.01', fill: 'none', stroke: 'currentColor', 'stroke-width': 2.4, 'stroke-linecap': 'round'}
  ]));
  const menu = element('div', null, 'msg-menu');
  menu.setAttribute('role', 'menu');
  menu.hidden = true;
  // Rows render while a run is live, so what is possible is asked on open.
  const checks = [];
  for (const [text, run, disabled] of entries) {
    const item = button(text, () => { closeMessageMenu(); run(); });
    item.setAttribute('role', 'menuitem');
    item.type = 'button';
    const refresh = () => { item.disabled = Boolean(typeof disabled === 'function' ? disabled() : disabled); };
    refresh();
    checks.push(refresh);
    menu.append(item);
  }
  trigger.onclick = event => {
    event.stopPropagation();
    const wasOpen = openMessageMenu?.trigger === trigger;
    closeMessageMenu();
    if (wasOpen) return;
    for (const refresh of checks) refresh();
    menu.hidden = false;
    trigger.setAttribute('aria-expanded', 'true');
    openMessageMenu = {trigger, menu};
    menu.querySelector('button:enabled')?.focus({preventScroll: true});
  };
  wrap.append(trigger, menu);
  return wrap;
}

/** Load a past prompt, optionally sending it. Never silently overwrites a draft. */
function resendPrompt(v, text, submit) {
  if (view !== v || sending || !text || isRunning(v)) return;
  if (!['new', 'chat'].includes(v.s.id)) return;
  if (input.value && input.value !== text) {
    tell('Save or clear your draft before retrying.');
    return;
  }
  input.value = text;
  input.dispatchEvent(new Event('input'));
  input.focus();
  if (submit && !$('send').disabled) $('composer').requestSubmit();
  else tell('Prompt loaded into composer · press Enter to resend');
}

/** Walk up the turn tree to the prompt a reply answers. */
function flashPrompt(v, beforeSeq) {
  const marker = [...v.turns].reverse().find(turn => turn.sequence && turn.sequence < beforeSeq);
  if (!marker?.node?.isConnected) {
    tell('No earlier prompt in this chat.');
    return;
  }
  marker.node.classList.add('hit');
  marker.node.scrollIntoView({block: 'center'});
  setTimeout(() => marker.node.classList.remove('hit'), 1600);
}

function precedingUserPrompt(v, beforeSeq) {
  let latest = '';
  for (const item of v.items) {
    if (item.event.sequence && beforeSeq && item.event.sequence >= beforeSeq) break;
    if (item.tag === 'eve/chat-user-v0') latest = item.text;
    else if (item.tag === 'eve/chat-steer-v0') latest = item.text.slice(item.text.indexOf('\n') + 1);
  }
  return latest;
}

// An image sent with a prompt, from the copy kept with the chat.
function sentPicture(v, {event, text}) {
  let image = {};
  try { image = JSON.parse(text); } catch { /* The row still says an image was sent. */ }
  const name = String(image.stored || '').split('/').pop();
  const figure = element('figure', null, 'sent-picture');
  figure.dataset.seq = String(event.sequence || 0);
  const size = image.width && image.height ? image.width + ' × ' + image.height : '';
  const caption = element('figcaption', ['Image', size].filter(Boolean).join(' · '));
  figure.append(caption);
  const query = new URLSearchParams({project: v.p.id, key: v.s.key, session: v.s.id, name});
  fetch('/api/v0/image?' + query, {headers: {'X-Eve-Token': token || ''}, redirect: 'error'})
    .then(response => response.ok ? response.blob() : Promise.reject(new Error()))
    .then(createImageBitmap)
    .then(bitmap => {
      let large = false;
      const view = button(null, () => {
        large = !large;
        view.replaceChildren(drawPicture(bitmap, large ? 1200 : 320, large ? 800 : 180));
        view.setAttribute('aria-label', large ? 'Shrink image' : 'Enlarge image');
      }, 'Enlarge image');
      view.append(drawPicture(bitmap, 320, 180));
      figure.prepend(view);
    })
    .catch(() => { caption.textContent = 'Image no longer available'; });
  return figure;
}

function appendEvent(v, event) {
  if (event.sequence && event.sequence <= v.after) return;
  if (!event.sequence) {
    const key = v.after + ':' + event.payload;
    if (v.notices.has(key)) return;
    v.notices.add(key);
  }
  v.after = Math.max(v.after, event.sequence);
  const item = decode(event), {tag, fact, text} = item;
  v.items.push(item);
  if (fact?.phase) {
    v.phase = fact.phase;
    const turn = v.turns.at(-1);
    if (turn && ['FAILED','DONE','WAITING_FOR_HUMAN'].includes(v.phase)) {
      turn.state = {FAILED:'failed', DONE:'completed', WAITING_FOR_HUMAN:'waiting'}[v.phase];
    }
    return;
  }
  if (tag==='eve/harness-v0') {
    try {
      const fact=JSON.parse(text);
      if(fact.kind==='refused') $('events').append(element('p','Draft refused · '+fact.detail,'meta'));
      if (fact.kind?.startsWith('goal-')) goalFact(v, fact);
    } catch {}
    return;
  }
  if (tag === 'eve/loop-turn-v0' || tag === 'eve/turn-provider-v0' || event.kind === 'usage') return;
  if (tag === 'eve/image-attached-v0') { $('events').append(sentPicture(v, item)); return; }
  const user = tag === 'eve/chat-user-v0' || tag === 'eve/chat-steer-v0';
  // A new question starts after the last run ended, so nothing is in flight.
  if (tag === 'eve/chat-user-v0') stopCalls(v);
  // Eve sent the chat back to work. That is not something you said.
  const sentBack = tag === 'eve/chat-user-v0' && /^\[Goal check (\d+)\] Not done yet\.\s*([\s\S]*?)\s*Keep going until the goal is met\.$/.exec(text);
  if (sentBack) {
    v.checking = false;
    goalRow('Checked · not done yet', sentBack[2], 'more');
    return;
  }
  if (user || (event.kind === 'message' && !event.call)) {
    const body = tag === 'eve/chat-steer-v0' ? text.slice(text.indexOf('\n') + 1) : text;
    // A refused call has its own row, which says this in plain words.
    const refusal = !user && /^denied \S+ \([A-Z]\w+\): /.test(body) && v.refused;
    if (refusal) v.refused = false;
    if (!user && (!body.trim() || refusal)) {
      $('stage').classList.remove('empty');
      updateJumpBottom();
      return;
    }
    // The durable reply replaces the live preview of the same round.
    if (!user) v.lastReply = event.sequence;
    const article = element('article', null, user ? 'user' : 'assistant');
    article.dataset.seq = String(event.sequence || 0);
    article.setAttribute('aria-label', user ? 'You' : 'Eve');
    if (user) {
      const meta = element('div', null, 'turn-meta');
      v.turns.push({node:meta, sequence:event.sequence || 0, text:(withoutImages(body) || 'Image').replace(/\s+/g,' ').slice(0,100), state:'prompt', number:v.turns.length + 1});
      // Colour is the identity: the square carries the speaker, the number
      // is what the timeline needs. A second word repeating "You" is noise.
      const who = element('span', null, 'turn-who user');
      who.append(element('span', null, 'turn-sq'));
      const metaBtns = element('span', null, 'turn-meta-actions');
      metaBtns.append(messageMenu([
        ['Copy', () => copy(body).click()],
        ['Edit in composer', () => {
          input.value = body;
          input.dispatchEvent(new Event('input'));
          input.focus();
        }],
        ['Retry as a new turn', () => resendPrompt(v, body, true),
          () => Boolean(input.value) || isRunning(v) || !v.ready]
      ], 'Prompt actions'));
      meta.append(who, metaBtns);
      $('events').append(meta);
      // Preserve exact article.user.textContent contract.
      // A pasted image shows as itself below, so its file name stays out.
      article.textContent = withoutImages(body) === body.trim() ? body : withoutImages(body) || 'Image';
      $('events').append(article);
      if (!prefs(v.p, v.s).name && /^chat(-\d+)?$/.test(v.s.title)) {
        persistPref(v.p, v.s, {name: (withoutImages(body) || 'Image').split('\n')[0].slice(0, 54)});
      }
    } else {
      const head = element('div', null, 'turn-head');
      const headLeft = element('span', null, 'turn-head-left');
      // The square is the whole label: teal for a prompt, blue for a reply.
      const eveMark = element('span', null, 'turn-who assistant');
      eveMark.append(element('span', null, 'turn-sq'));
      headLeft.append(eveMark);
      head.append(headLeft);
      $('events').append(head);

      markdown(article, body, true);

      const source = label(v.p, v.s) + ' · #' + event.sequence;
      const saveExcerpt = async () => {
        try {
          await api('sources', {project: v.p.id}, JSON.stringify({
            op: 'save',
            source,
            session: v.s.key,
            sequence: event.sequence,
            text: body.slice(0, 4000)
          }));
          tell(body.length > 4000 ? 'Saved the first 4,000 characters' : 'Saved to project sources');
        } catch (err) {
          fail(err.message);
        }
      };
      const prevPrompt = precedingUserPrompt(v, event.sequence);
      head.append(messageMenu([
        ['Copy', () => copy(body).click()],
        ['Preview', () => artifact(body, 'markdown', source)],
        ['Save excerpt', saveExcerpt],
        ['New chat from reply', () => {
          if (sending) return;
          select(v.p, 'new');
          insert('Context from ' + source + '\n' + body.slice(0, 1800) + '\n\n');
        }, direct(v.p)],
        ['Branch here', () => branchAt(v, event.sequence), direct(v.p) || !(event.sequence > 0)],
        ['Retry prompt', () => resendPrompt(v, prevPrompt, false), !prevPrompt || direct(v.p)],
        ['Tree · go back', () => flashPrompt(v, event.sequence), !(event.sequence > 0)]
      ], 'Reply actions'));
      $('events').append(article);
    }

    if (v.focusSeq && event.sequence === v.focusSeq) {
      article.classList.add('hit');
      article.scrollIntoView({block: 'center'});
      v.focusSeq = 0;
    }
  } else {
    const turn = v.turns.at(-1);
    if (turn && (tag === 'eve/provider-failure-v0' || activityStatus(item) === 'failed')) turn.state = 'failed';
    const call = event.call || fact?.call;
    if (tag === 'eve/provider-failure-v0' && fact) {
      const card = element('div', null, 'card provider-error');
      card.dataset.seq = String(event.sequence || 0);
      const head = element('div', null, 'line');
      head.append(element('b', fact.class === 'too long' ? 'Message too long' : 'Provider error · ' + (fact.provider || 'provider')));
      if (event.sequence) head.append(element('span', '#' + event.sequence, 'turn-seq'));
      const detailText = fact.detail || fact.class || 'Provider request failed';
      card.append(head, element('p', detailText));
      if (fact.raw && fact.raw.trim() && fact.raw.trim() !== detailText) {
        const rawDetails = element('details');
        rawDetails.append(element('summary', fact.class === 'too long' ? 'Sizes' : 'Upstream response'), element('pre', fact.raw.trim()));
        card.append(rawDetails);
      }
      const actions = element('div', null, 'actions');
      actions.append(
        ...(fact.class === 'too long' ? [] : [button('Configure provider', () => openConnect(fact.provider))]),
        button('Switch model', () => openModels()),
        copy(fact.raw || detailText)
      );
      card.append(actions);
      $('events').append(card);
    } else if (call) {
      if (!v.calls.has(call)) {
        const group = element('details');
        group.append(element('summary', call + ' · Tool activity'));
        $('events').append(group);
        v.calls.set(call, group);
      }
      const group = v.calls.get(call);
      const status = activityStatus(item);
      if (status) group.dataset.status = status;
      callSummary(group.firstChild, item);
      if (event.kind === 'call-admitted') group.dataset.inflight = '';
      else if (fact?.kind === 'call') delete group.dataset.inflight;
      group.append(activity(item));
    } else {
      if (fact?.kind === 'approval') v.refused = !String(fact.decision).startsWith('Allowed');
      const call = callItBelongsTo(v, item);
      const node = activity(item);
      node.dataset.seq = String(event.sequence || 0);
      (call || $('events')).append(node);
    }
  }
  $('stage').classList.remove('empty');
  updateJumpBottom();
}

function composerState(v) {
  if (sending) return 'sending';
  if (v.run.state === 'partial' || v.run.state === 'interrupted') return v.run.state;
  if (v.run?.pending_approval || (!isRunning(v) && v.phase === 'WAITING_FOR_HUMAN' && v.run.state === 'idle')) return 'waiting';
  if (isRunning(v)) return 'running';
  if (v.run.state === 'failed' || v.phase === 'FAILED') return 'failed';
  if (v.run.state === 'completed' || v.phase === 'DONE') return 'completed';
  return 'idle';
}

function updateByteMeter() {
  const len = bytes(input.value);
  const meter = $('byte-meter');
  if (len >= PROMPT_LIMIT / 2) {
    meter.hidden = false;
    meter.textContent = len.toLocaleString() + ' / ' + PROMPT_LIMIT.toLocaleString() + ' B';
    meter.className = 'byte-meter' + (len > PROMPT_LIMIT ? ' over' : len >= PROMPT_LIMIT * 0.85 ? ' warn' : '');
  } else {
    meter.hidden = true;
  }
}

function updateSettingsPolicy(v) {
  const meta = policyMeta(sessionPolicy(v));
  $('settings').dataset.policy = meta.code;
  $('settings').title = 'Settings · ' + meta.fullLabel;
  $('tools').dataset.mode = meta.shortLabel;
  $('tools').setAttribute('aria-label', 'Tools & approvals · ' + meta.shortLabel);
  renderRunControls(v);
}

// One stop per submitted prompt. Keep button nodes stable while following a run.
const historyPane = $('scroll'), timeline = $('timeline');
const turnNames = {prompt:'Sent', completed:'Completed', running:'Working', sending:'Sending',
  waiting:'Approval needed', failed:'Failed', partial:'Partial reply', interrupted:'Interrupted'};
const promptPreview = $('prompt-preview');
function previewPrompt(mark) {
  promptPreview.hidden = !mark;
  if (!mark) return;
  promptPreview.textContent = mark.getAttribute('aria-label');
  const rect = mark.getBoundingClientRect();
  const pane = timeline.parentElement.getBoundingClientRect();
  const y = rect.top - pane.top + (rect.height - promptPreview.offsetHeight) / 2;
  promptPreview.style.top = Math.max(0, Math.min(y, pane.height - promptPreview.offsetHeight)) + 'px';
}
timeline.onpointerleave = timeline.onfocusout = timeline.onscroll = () => previewPrompt(null);
let mapFrame = 0;
function queueMap() {
  if (!mapFrame) mapFrame = requestAnimationFrame(() => {
    mapFrame = 0;
    if (!view) return;
    const {turns} = view;
    const range = historyPane.scrollHeight - historyPane.clientHeight;
    // Keep the first prompt visible as a useful breakpoint. The marker is
    // meaningful as soon as a message has been sent, even before a second
    // turn creates a range to navigate between.
    timeline.hidden = !turns.length;
    if (timeline.hidden) return previewPrompt(null);
    const top = historyPane.getBoundingClientRect().top;
    const anchor = Math.min(historyPane.clientHeight * 0.28, 120);
    let low = 0, high = turns.length;
    while (low < high) {
      const mid = (low + high) >> 1;
      if (turns[mid].node.getBoundingClientRect().top <= top + anchor) low = mid + 1;
      else high = mid;
    }
    const current = range - historyPane.scrollTop < 2 ? turns.length - 1 : Math.max(0, low - 1);
    const last = turns.at(-1);
    const status = composerState(view);
    const state = status === 'idle' ? last.state : status;
    if (timeline.childElementCount !== turns.length || view.mapState !== state) {
      const start = Math.max(0, timeline.childElementCount - 1);
      for (let i = start; i < turns.length; i++) {
        const turn = turns[i];
        if (!turn.mark) {
          turn.mark = button(null, () => {
            previewPrompt(null);
            view.autoScroll = false;
            view.focusSeq = 0;
            inspect(false, turn);
            // Beside the chat on a wide screen, so the prompt stays in view.
            dialog.classList.add('drawer');
            turn.node.scrollIntoView({block:'start'});
            queueMap();
          });
          turn.mark.append(element('span', String(i + 1), 'timeline-index'));
          turn.mark.onpointerenter = turn.mark.onfocus = () => previewPrompt(turn.mark);
          turn.mark.tabIndex = -1;
          timeline.append(turn.mark);
        }
        const kind = turn === last ? state : turn.state;
        turn.mark.dataset.state = kind;
        turn.mark.setAttribute('aria-label', 'You #' + (i+1) + ' · ' + (turnNames[kind] || 'Sent') + ' · ' + turn.text);
      }
      view.mapState = state;
    }
    const mark = turns[current].mark;
    if (view.mapCurrent !== mark) {
      if (view.mapCurrent) {
        view.mapCurrent.removeAttribute('aria-current');
        view.mapCurrent.tabIndex = -1;
      }
      mark.setAttribute('aria-current', 'true');
      mark.tabIndex = 0;
      view.mapCurrent = mark;
      if (!timeline.contains(document.activeElement)) {
        timeline.scrollTop = Math.max(0, mark.offsetTop - 8);
      }
    }
  });
}
timeline.onkeydown = e => {
  if (e.key === 'Escape') return previewPrompt(null);
  const next = {ArrowDown:e.target.nextElementSibling, ArrowUp:e.target.previousElementSibling,
    Home:timeline.firstElementChild, End:timeline.lastElementChild}[e.key];
  if (next?.focus) { e.preventDefault(); next.focus(); }
};
const mapResize = new ResizeObserver(queueMap);
mapResize.observe(historyPane);
mapResize.observe($('events'));
// Turning a phone or dragging the window keeps the newest message in sight.
new ResizeObserver(() => scrollToBottom()).observe($('scroll'));

function updateJumpBottom() {
  queueMap();
  const scroll = $('scroll');
  const dist = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight;
  $('jump-bottom').hidden = $('stage').classList.contains('empty') || dist <= (view?.autoScroll ? 140 : 2);
}

let programmaticScroll = false;
function scrollToBottom(v = view) {
  if (!v || v !== view || v.focusSeq || !v.autoScroll) return;
  const scroll = $('scroll');
  programmaticScroll = true;
  scroll.scrollTop = scroll.scrollHeight;
  requestAnimationFrame(() => {
    if (v === view && v.autoScroll && !v.focusSeq) {
      scroll.scrollTop = scroll.scrollHeight;
    }
    programmaticScroll = false;
    updateJumpBottom();
  });
}

$('scroll').addEventListener('scroll', () => {
  if (!programmaticScroll && view && !view.focusSeq) {
    const scroll = $('scroll');
    const dist = scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight;
    if (dist <= 2) view.autoScroll = true;
    else if (dist > 120) view.autoScroll = false;
  }
  updateJumpBottom();
});
$('jump-bottom').onclick = () => {
  if (view) { view.focusSeq = 0; view.autoScroll = true; }
  scrollToBottom();
};

function elapsedText(ms) {
  const total = Math.max(0, Math.floor(ms / 1000));
  return total < 60 ? total + 's' : Math.floor(total / 60) + 'm ' + String(total % 60).padStart(2, '0') + 's';
}

/**
 * The turn in flight: what the model has written so far, what it is doing,
 * and for how long.
 *
 * The text is a preview. The journal's reply replaces it, which is why text
 * whose round has already settled (`live.after` is older than the last
 * durable reply) is never shown twice.
 */
function renderLiveTurn(v) {
  const box = $('live-turn');
  const activeRun = v && v === view && v.s.key !== 'new' && isRunning(v) && !v.run?.pending_approval;
  if (!activeRun) {
    box.hidden = true;
    box.replaceChildren();
    return;
  }
  const wasHidden = box.hidden;
  if (!box.firstChild) {
    const strip = element('div', null, 'live-turn-box');
    const line = element('div', null, 'live-line');
    const clock = element('span', '', 'live-clock');
    clock.setAttribute('aria-hidden', 'true');
    const wave = element('canvas', null, 'live-wave');
    wave.setAttribute('aria-hidden', 'true');
    line.append(element('span', null, 'state-dot running'), element('span', '', 'live-label'), wave, clock);
    strip.append(element('div', null, 'live-text'), line);
    box.append(strip);
  }
  const live = v.run.live;
  let text = live && v.lastReply <= live.after ? live.text : '';
  // Not the model's words: it is busy, and Eve says when it tries again.
  const waiting = text.startsWith('\u001f') ? text.slice(1) : '';
  if (waiting) text = '';
  const body = box.querySelector('.live-text');
  const arrived = Math.max(0, text.length - (v.liveTarget || '').length);
  v.liveTarget = text;
  v.liveClipped = Boolean(live?.clipped);
  flowLiveText(v, body);
  let doing = waiting ? 'The model is busy · ' + waiting : text ? 'Writing…' : 'Thinking…', mode = 'thinking';
  for (const group of v.calls.values()) {
    if ('inflight' in group.dataset && group.firstChild?.textContent) {
      doing = [...group.firstChild.children].map(part => part.textContent).filter(Boolean).join(' ');
      mode = 'running';
    }
  }
  if (v.run.state === 'stopping') doing = 'Stopping…';
  const labelNode = box.querySelector('.live-label');
  if (labelNode.textContent !== doing) labelNode.textContent = doing;
  tickClock();
  box.hidden = false;
  signal.run(mode, arrived);
  if (wasHidden) scrollToBottom(v);
}

/**
 * Text arrives in one lump per poll. Let it out over the time until the
 * next one, so it reads as writing. Never behind by more than a poll, and
 * long replies, whose every redraw costs more, skip the effect.
 */
function flowLiveText(v, body) {
  clearTimeout(v.flow);
  if (v !== view || !body.isConnected) return;
  const target = v.liveTarget, shown = body.dataset.text || '';
  if (shown === target) return;
  let next = target;
  if (target.startsWith(shown) && target.length < 8000 && !signal.still() && !document.hidden) {
    v.flowStep = Math.max(v.flowStep || 0, Math.ceil((target.length - shown.length) / 5));
    let end = shown.length + v.flowStep;
    // Do not cut a surrogate pair in half.
    if (/[\uD800-\uDBFF]/.test(target[end - 1] || '')) end++;
    next = target.slice(0, end);
  }
  body.dataset.text = next;
  body.replaceChildren();
  if (next) {
    if (v.liveClipped) body.append(element('p', '… earlier text appears when the reply settles', 'meta'));
    markdown(body, next, false);
  }
  scrollToBottom(v);
  if (next === target) v.flowStep = 0;
  else v.flow = setTimeout(() => flowLiveText(v, body), 45);
}

function tickClock() {
  const clock = document.querySelector('.live-clock');
  if (clock) clock.textContent = view?.startedAt ? elapsedText(performance.now() - view.startedAt) : '';
}
setInterval(tickClock, 1000);

function controls() {
  showPictures();
  if (!view) return;
  const v = view, running = isRunning(v), readonly = !['new', 'chat'].includes(v.s.id);
  const disabled = readonly || sending || v.discovering;
  const before = $('composer').dataset.state, now = composerState(v);
  $('composer').dataset.state = now;
  // Only a run seen finishing earns the sweep, not a finished chat reopened.
  if (v.wasRunning && before === 'running' && now === 'completed') {
    $('composer').classList.add('settled');
    setTimeout(() => $('composer').classList.remove('settled'), 1000);
  }
  v.wasRunning = running;
  // A started call is only running while its run is: one left behind by a
  // run that died must not blink for ever.
  if (running) {
    for (const group of v.calls.values()) {
      if ('inflight' in group.dataset) group.firstChild.firstElementChild?.classList.add('running');
    }
  } else stopCalls(v);
  $('queue-next').hidden=!running;
  $('steer-now').hidden=!running || workspace.demo;
  $('queue-next').disabled=disabled || !input.value.trim() || queued(v).length>=8;
  input.disabled = disabled;
  $('attach').disabled = disabled;
  $('start-goal').disabled = disabled || workspace.demo || Boolean(v.run?.goal);
  input.placeholder = running ? 'Queue a follow-up…' : readonly ? 'Read-only journal'
    : mobile.matches ? 'Message Eve' : 'Message Eve · @ for files';
  const sendBtn = $('send');
  sendBtn.replaceChildren(running
    ? svgEl('0 0 20 20', 14, 14, [{tag: 'rect', x: 5, y: 5, width: 10, height: 10, rx: 2, fill: 'currentColor'}])
    : svgEl('0 0 20 20', 16, 16, [{d: 'M10 15V5M5.5 9.5L10 5l4.5 4.5', fill: 'none', stroke: 'currentColor', 'stroke-width': '2', 'stroke-linecap': 'round', 'stroke-linejoin': 'round'}])
  );
  sendBtn.setAttribute('aria-label', running ? 'Stop run' : 'Send message');
  sendBtn.disabled = sending || (running ? v.run.state === 'stopping' :
    disabled || !v.ready || !input.value.trim() || bytes(input.value) > PROMPT_LIMIT);
  $('new-session').disabled = direct(v.p) || sending;
  if ($('more')) $('more').disabled = false;
  // Starter prompts without a provider are four dead ends; the first-run
  // card is the only useful thing on the screen until a model exists.
  $('suggestions').hidden = disabled || !!input.value || !$('first-run').hidden;
  renderContinue(v);
  updateByteMeter();
  updateSettingsPolicy(v);
  renderLiveTurn(v);
  updateJumpBottom();
}

/**
 * Every dead end in one voice: what happened, what it cost, what to do.
 *
 * Written as one table because they were written at different times and
 * had drifted into three registers — an apology, a shrug, and a
 * command. A failure the operator cannot act on is a bug report waiting
 * to happen, so each line ends in the action that resolves it.
 */
function failureMessage(run) {
  return ({
    stray_file: 'A file that is not one of Eve\u2019s is in this chat\u2019s folder · nothing was sent · eve doctor in a terminal names it; move it out, then send again.',
    damaged: 'This chat\u2019s record is damaged · nothing was sent · start a new chat to carry on; eve doctor in a terminal names the file.',
    session_locked: 'Another Eve process is writing this journal · nothing was sent · close the other window, then retry.',
    provider: 'The provider refused the turn · the prompt was kept, not spent · check the key and model under Models.',
    too_long: 'The message is longer than this model takes · nothing was sent · send less at once, or pick a model that takes more.',
    startup: 'This journal could not be opened · nothing was sent · check the folder still exists, then reopen the chat.',
    goal: 'The goal is not met yet · send a message to go on, or stop the goal below.',
    execution: 'A tool call failed and the run stopped there · earlier calls stand · review Activity before rerunning.',
    policy_save: 'The approval policy did not save · the previous policy is still in force · set it again before sending.',
    output_limit: 'The reply hit the output limit · it is partial, not complete · review the changes, then continue.'
  })[run.category] || 'The run failed · see Activity for the last event · check provider settings if it repeats.';
}

/** Whether the run ended before the message reached the chat's record. */
function neverOpened(run) {
  return run.state === 'failed' && ['startup', 'session_locked', 'stray_file', 'damaged'].includes(run.category);
}

/**
 * Puts a message back in the box when the chat could not be opened. The
 * record never held it, so the thread has no row for it and no failure
 * to show: without this the words are simply gone.
 */
function returnUnsent(v) {
  const key = keyFor('last', v.p.id, v.s.key), text = sessionStorage.getItem(key);
  if (!neverOpened(v.run) || !text || input.value) return;
  sessionStorage.removeItem(key);
  input.value = text;
  input.dispatchEvent(new Event('input'));
}

function showState(v) {
  if (sending || v !== view) return;
  if (bytes(input.value) > PROMPT_LIMIT) return notice('Message exceeds ' + LIMIT_TEXT + '.');
  if (v.run.next_policy && isRunning(v)) return notice(
    (v.run.state === 'stopping' ? 'Stopping…' : 'Working…') + ' · Next turn: ' + policyMeta(v.run.next_policy).shortLabel);
  if (v.run.state === 'stopping') return notice('Stopping…');
  if (v.run?.pending_approval || v.run?.pending_question) return notice();
  if (v.run.state === 'running') return notice('Working…');
  if (v.discovering) return notice('Opening journal…');
  if (v.s.id !== 'chat' && v.s.key !== 'new') return notice('Read-only journal');
  if (v.run.state === 'interrupted') return notice('Interrupted · review activity before resuming');
  if (neverOpened(v.run)) return notice(failureMessage(v.run));
  if (v.run.category !== 'policy_save' && composerState(v) === 'failed') return notice();
  if (v.run.state === 'partial' || v.run.category === 'policy_save') {
    if (input.value && v.run.category !== 'policy_save') return notice();
    const last = sessionStorage.getItem(keyFor('last', v.p.id, v.s.key));
    return notice(failureMessage(v.run) + (last && !input.value ? ' Retry restores the prompt.' : ''),
      last && !input.value ? () => { input.value = last; input.dispatchEvent(new Event('input')); input.focus(); } : null);
  }
  if (v.phase === 'WAITING_FOR_HUMAN') return notice('Waiting for human input · check Activity');
  if (v.flash) return notice(v.flash);
  if (v.run.state === 'completed' || v.phase === 'DONE') return notice();
  notice(({RUNNING: 'Last journal state · running'})[v.phase] || '');
}

function schedule(v, ms) {
  clearTimeout(v.timer);
  if (view === v) v.timer = setTimeout(() => follow(v), ms);
}

// The chat whose first message was just accepted: its run is known to exist
// before any poll has been able to say so.
let justSent = '';

async function follow(v) {
  if (view !== v || v.s.key === 'new') return;
  const epoch = ++v.epoch;
  const stale = () => v !== view || epoch !== v.epoch;
  const query = {project: v.p.id, key: v.s.key, session: v.s.id};
  try {
    const run = await api('run', query);
    if (stale()) return;
    alertUser(v, v.run, run);
    v.run = run;
    v.heard = true;
    if (!v.discovering) returnUnsent(v);
    renderGoal(v);
    v.startedAt = run.elapsed_ms == null ? 0 : performance.now() - run.elapsed_ms;
    if (run.active_policy) v.s.approval = run.active_policy;
    renderApprovalDock(v);
    // Publish a held approval and the waiting state in the same paint.
    if (run.pending_approval || run.pending_question) controls();
    if (v.discovering) {
      const fresh = await api('workspace');
      if (stale()) return;
      const project = fresh.projects.find(p => p.id === v.p.id);
      const found = project?.sessions.find(s => s.key === v.s.key);
      if (found) {
        // The first turn saves the chat's settings when it ends. Until then
        // the page is the one that knows what it was sent with.
        if (!found.provider && v.s.provider) {
          Object.assign(found, {provider: v.s.provider, model: v.s.model, approval: v.s.approval || found.approval});
        }
        workspace = fresh;
        select(project, v.s.key, 'replaceState');
        return;
      }
      if (!isRunning(v)) {
        const original = sessionStorage.getItem(keyFor('last', v.p.id, v.s.key));
        select(v.p, 'new', 'replaceState');
        if (original && !input.value) { input.value = original; input.dispatchEvent(new Event('input')); }
        notice('No journal created. ' + failureMessage(run), () => input.focus());
        return;
      }
      controls(); showState(v); schedule(v, 400);
      return;
    }
    if (v.after) query.after = v.after;
    const data = await api('events', query);
    if (stale()) return;
    v.early = 0;
    const start = v.items.length, drawn = $('events').childElementCount;
    for (const event of data.events) appendEvent(v, event);
    // History appears at once; only what happens while you watch moves. A
    // reply takes the place of its own preview, so it must not fade in.
    if (v.watched) {
      for (const node of [...$('events').children].slice(drawn)) {
        if (!node.matches('article.assistant, .turn-head')) node.classList.add('arrive');
      }
    }
    v.watched = !data.truncated;
    const state = v.run.pending_approval || v.run.pending_question ? 'waiting' : isRunning(v) ? run.state : ['failed','partial','interrupted'].includes(run.state) ? run.state : v.phase?.toLowerCase().replaceAll('_', ' ');
    if (prefs(v.p, v.s).state !== state || v.items.length !== start) {
      v.s.high_water = v.after;
      save({...prefs(v.p, v.s), state}, 'prefs', v.p.id, v.s.key);
      rail();
    }
    v.ready = !data.truncated;
    renderGoal(v);
    refreshActivityApproval(v);
    controls(); showState(v);
    await drainQueue(v);
    if(stale()) return;
    if (v.ready && v.sendWhenReady !== undefined) {
      const same = v.sendWhenReady === input.value;
      delete v.sendWhenReady;
      // Text changed since is still being written.
      if (same && isRunning(v)) enqueue();
      else if (same && !$('send').disabled) $('composer').requestSubmit();
    }
    scrollToBottom(v);
    updateJumpBottom();
    schedule(v, data.truncated ? 20 : isRunning(v) ? 250 : 2200);
  } catch (err) {
    if (stale()) return;
    v.ready = false; controls();
    delete v.sendWhenReady;
    if (err.status === 404 && err.message === 'Project unavailable') return load(history.state);
    // The journal is read while the run writes it: a new chat is listed a
    // moment before it can be opened, and a half-written record asks for
    // recovery. With the run alive that is only too early, so look again
    // soon; if it lasts, say so as before.
    if ((err.status === 404 || err.status >= 500) && (isRunning(v) || (justSent === v.s.key && !v.after)) && (v.early = (v.early || 0) + 1) <= 20) {
      if (!v.after) notice('Opening journal…');
      schedule(v, 150);
      return;
    }
    // Why the last message was not sent matters more than the same record
    // refusing to be read.
    if (err.status >= 500 && neverOpened(v.run)) notice(failureMessage(v.run));
    else notice(err.message, () => follow(v));
    schedule(v, 4000);
  }
}

function select(p, key, method = 'pushState', focusSeq = 0) {
  generation++;
  modelsData = null;
  $('close').disabled = false;
  dialog.oncancel = null;
  if (view) {
    clearTimeout(view.timer); view.epoch++;
    // One left before it could say whether it is at work is asked once more.
    if (isRunning(view) || !view.heard) watchElsewhere(view.p, view.s, isRunning(view) ? view.run : null);
  }
  closeDockMenu();
  toggleMoreMenu(false);
  if (dialog.open) dialog.close();
  if (mobile.matches) navigation(false);
  const existing = p.sessions.find(s => s.key === key);
  const s = existing || (key && key !== 'new' ? {key, id: 'chat', title: 'Opening chat…'} :
    (key !== 'new' || direct(p)) && sorted(p).find(item => !prefs(p, item).archived || direct(p))
    || {key: 'new', id: 'new', title: 'New chat'});
  view = {
    p, s,
    run: {state: 'idle', pending_approval: null},
    items: [], turns: [], after: 0, epoch: 0, lastReply: 0, startedAt: 0,
    calls: new Map(), notices: new Set(),
    discovering: !existing && !!key && key !== 'new',
    ready: s.key === 'new',
    autoScroll: !focusSeq,
    focusSeq
  };
  persistPref(p, null, {last: s.key, visited: Date.now()});
  history[method]({project: p.id, session: s.key, folder: p.root}, '', location.pathname);
  $('events').replaceChildren();
  $('timeline').replaceChildren();
  $('timeline').hidden = true;
  $('approval').hidden = true;
  $('approval').replaceChildren();
  $('stage').classList.toggle('empty', s.key === 'new');
  $('menu-folder-name').textContent = p.root;
  $('menu-folder').title = 'Open projects · ' + p.root;
  $('menu-folder').disabled = false;
  $('menu-project').textContent = label(p);
  $('menu-project').title = p.root;
  $('menu').setAttribute('aria-label', 'Open sidebar · ' + label(p));
  $('search').value = '';
  archived = !!prefs(p, s).archived;
  input.value = sessionStorage.getItem(draft(view)) || '';
  renderQueue(view);
  rail();
  controls();
  notice(view.ready ? '' : 'Loading conversation…');
  refreshContribStrip(view);
  refreshModels(view);
  if (!view.ready) follow(view);
  else {
    openStart(view);
    signal.wake();
    maybeOfferSetup();
    if (!mobile.matches) input.focus();
  }
}

$('menu-folder').onclick = () => { toggleMoreMenu(false); openHub(); };
$('new-session').onclick = () => { select(view.p, 'new'); if (!dialog.open) input.focus(); };

input.oninput = () => {
  signal.bump();
  if (view) view.flash = '';
  sessionStorage.setItem(draft(view), input.value);
  controls();
  showState(view);
  if (mentionToken()) {
    clearTimeout(mentionState.timer);
    mentionState.timer = setTimeout(loadMentions, 120);
  } else {
    closeMentions();
  }
};

// DSH-015: `@` in the composer offers project files and recent chats.
//
// The picker only offers what the host will accept. Files come from
// /api/v0/mentions, which answers with names the resolver can inline
// (in root, not secret-shaped, not ignored by the project's own
// gitignore); chats come from the same answer, as the sibling sessions
// that resolver turns into a `<chat>` pointer rather than a transcript.
// Anything else is refused at submit with a message, so a candidate
// here is never a name that fails after the fact.
const mentionState = {node: null, items: [], index: 0, span: null, seq: 0, timer: 0, query: ''};

function mentionToken() {
  const caret = input.selectionStart;
  if (caret == null || caret !== input.selectionEnd) return null;
  const before = input.value.slice(0, caret);
  const at = before.lastIndexOf('@');
  if (at < 0) return null;
  if (at > 0 && !/\s/.test(before[at - 1])) return null;
  // A quoted reference may hold spaces, so it reads to its closing
  // quote instead of to the first gap: typing @"docs dir completes the
  // same way a picked name does.
  if (before[at + 1] === '"') {
    const quoted = before.slice(at + 2);
    if (quoted.includes('"')) return null;
    return {start: at, end: caret, query: quoted};
  }
  const fragment = before.slice(at + 1);
  // A space ends the token: the operator moved on to writing prose.
  if (/[\s]/.test(fragment)) return null;
  return {start: at, end: caret, query: fragment};
}

function closeMentions() {
  clearTimeout(mentionState.timer);
  mentionState.timer = 0;
  mentionState.seq++;
  mentionState.items = [];
  mentionState.index = 0;
  mentionState.span = null;
  mentionState.query = '';
  mentionState.node?.remove();
  mentionState.node = null;
}

function mentionOption(item) {
  const row = element('button', null, 'mention-option');
  row.type = 'button';
  row.setAttribute('role', 'option');
  row.setAttribute('aria-selected', String(mentionState.items.indexOf(item) === mentionState.index));
  row.append(
    element('span', item.kind === 'chat' ? 'Chat' : 'File', 'mention-kind'),
    element('span', item.label, 'mention-label')
  );
  if (item.detail) row.append(element('span', item.detail, 'mention-detail'));
  // mousedown, not click: the textarea would blur and take the caret
  // with it before a click could land on the row.
  row.onmousedown = e => { e.preventDefault(); pickMention(item); };
  return row;
}

function renderMentions() {
  closeMentions();
  const token = mentionToken();
  if (!token || !view?.p || !view?.s || input.disabled) return;
  mentionState.span = token;
  mentionState.query = token.query;
  mentionState.node = element('div', null, 'mention-picker');
  mentionState.node.id = 'mentions';
  mentionState.node.setAttribute('role', 'listbox');
  mentionState.node.setAttribute('aria-label', 'Mention a file or chat');
  mentionState.node.append(element('div', 'Searching…', 'mention-empty'));
  $('composer').append(mentionState.node);
}

async function loadMentions() {
  const token = mentionToken();
  if (!token) return closeMentions();
  if (!mentionState.span || mentionState.span.start !== token.start) renderMentions();
  mentionState.span = token;
  const seq = ++mentionState.seq;
  const v = view;
  let data;
  try {
    data = await api('mentions', {project: v.p.id, key: v.s.key, session: v.s.id, q: token.query});
  } catch {
    // A picker that cannot answer says nothing rather than offering a
    // guess: the operator can still type the whole reference by hand.
    if (seq === mentionState.seq) closeMentions();
    return;
  }
  if (seq !== mentionState.seq) return;
  const items = [
    // `mention` is the spelling the grammar accepts, which for a spaced
    // path is the quoted form: the label stays readable, the insert
    // resolves.
    ...data.files.map(file => ({kind: 'file', label: '@' + file.path, insert: '@' + file.mention, detail: ''})),
    ...data.chats.map(chat => ({
      kind: 'chat',
      label: '@' + chat.key,
      insert: '@' + chat.mention,
      detail: `${Math.max(1, Math.round(chat.bytes / 1024))} KiB on disk`
    }))
  ];
  mentionState.items = items;
  mentionState.index = 0;
  const node = mentionState.node;
  if (!node) return;
  node.replaceChildren();
  if (!items.length) {
    const scope = token.query ? `No file or chat matches “${token.query}”.` : 'No file or chat to mention here.';
    node.append(element('div', scope, 'mention-empty'));
    return;
  }
  for (const group of ['file', 'chat']) {
    const rows = items.filter(item => item.kind === group);
    if (!rows.length) continue;
    node.append(element('div', group === 'file' ? 'Files' : 'Chats', 'mention-group'));
    for (const row of rows) node.append(mentionOption(row));
  }
}

function pickMention(item) {
  if (!mentionState.span) return;
  // Letters typed since the list was fetched belong to the reference too.
  const now = mentionToken();
  const span = now?.start === mentionState.span.start ? now : mentionState.span;
  input.setRangeText(item.insert + ' ', span.start, span.end, 'end');
  input.dispatchEvent(new Event('input'));
  closeMentions();
  input.focus();
}

// The marked entry, unless the text has moved on and only another one, or
// none, still fits it.
function markedMention() {
  const typed = (mentionToken()?.query || '').toLowerCase();
  const {items, index, span} = mentionState;
  if (typed === (span?.query || '').toLowerCase()) return items[index];
  return [items[index], ...items].find(item => item?.label.toLowerCase().includes(typed));
}

function moveMention(step) {
  if (!mentionState.node || !mentionState.items.length) return;
  const count = mentionState.items.length;
  mentionState.index = (mentionState.index + step + count) % count;
  const rows = [...mentionState.node.querySelectorAll('.mention-option')];
  rows.forEach((row, index) => row.setAttribute('aria-selected', String(index === mentionState.index)));
  rows[mentionState.index]?.scrollIntoView({block: 'nearest'});
}

input.onkeydown = e => {
  if (mentionState.node) {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      moveMention(e.key === 'ArrowDown' ? 1 : -1);
      return;
    }
    const marked = (e.key === 'Enter' || e.key === 'Tab') && !e.isComposing && markedMention();
    if (marked) {
      e.preventDefault();
      pickMention(marked);
      return;
    }
    if (e.key === 'Escape') {
      e.preventDefault();
      closeMentions();
      return;
    }
  }
  if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
    e.preventDefault();
    if (isRunning(view)) enqueue();
    else if (!$('send').disabled) $('composer').requestSubmit();
    // The chat is still being read: it goes out when that is done.
    else if (view && !view.ready && !sending) view.sendWhenReady = input.value;
  }
};

$('composer').addEventListener('click', e => {
  if (e.target.matches('#composer, .composer-bar')) input.focus();
});

$('composer').onsubmit = async e => {
  e.preventDefault();
  if ($('send').disabled) return;
  if (policySave && !isRunning(view)) {
    const asked = view;
    if (!await policySave || view !== asked || $('send').disabled) return;
  }
  closeMentions();
  const v = view, text = input.value, stop = isRunning(v);
  if (!stop && text.trim() === '/new' && !direct(v.p)) {
    input.value = '';
    input.dispatchEvent(new Event('input'));
    select(v.p, 'new');
    return;
  }
  v.flash = '';
  const query = {project: v.p.id, key: v.s.key, session: v.s.id};
  const pendingModel = (!stop && v.s.key === 'new' && !workspace.demo) ? resolvedActiveModel(v) : null;
  if (pendingModel && (!pendingModel.configured || !pendingModel.provider || !pendingModel.model)) {
    openModels();
    return;
  }
  if (pendingModel) {
    query.provider = pendingModel.provider;
    query.model = pendingModel.model;
  }
  const pendingPolicy = (!stop && v.s.key === 'new') ? getPendingPolicy(v.p) : null;
  if (pendingPolicy) {
    query.policy = pendingPolicy;
  }
  const thinking = !stop && v.s.key === 'new' && resolvedActiveModel(v).info?.thinking_levels ? sessionThinking(v) : 'off';
  if (thinking !== 'off') query.thinking = thinking;
  if (!stop && nextIsGoal) query.goal = '1';
  nextIsGoal = false;
  clearTimeout(v.timer); v.epoch++;
  sending = true; controls(); notice(stop ? 'Stopping…' : 'Sending…');
  let error;
  try {
    if (stop) {
      v.run = await api('stop', {...query, run: v.run.run}, '');
    } else {
      v.autoScroll = true;
      const result = await api('prompt', query, text);
      justSent = result.key;
      sessionStorage.setItem(keyFor('last', v.p.id, result.key), text);
      if (thinking !== 'off') save({...read('prefs', v.p.id, result.key), thinking}, 'prefs', v.p.id, result.key);
      if (sessionStorage.getItem(draft(v)) === text) sessionStorage.removeItem(draft(v));
      if (pendingModel) setPendingModel(v.p, null);
      if (view === v) {
        input.value = '';
        if (v.s.key === 'new') {
          select(v.p, result.key, 'replaceState');
          if (pendingPolicy && view) {
            view.s.approval = pendingPolicy;
            updateSettingsPolicy(view);
          }
          if (pendingModel && view) {
            view.s.provider = pendingModel.provider;
            view.s.model = pendingModel.model;
            renderModelUI();
          }
        } else {
          v.run = {run: result.run, state: 'running', pending_approval: null};
          scrollToBottom(v);
        }
      }
    }
  } catch (err) {
    error = err;
  } finally {
    sending = false; controls();
    if (v !== view && view?.ready) showState(view);
    if (v === view) {
      if (error) {
        const said = refused(error) ? error.message : error.message + ' Check activity before resending.';
        if (error.status === 404 && error.message === 'Project unavailable') {
          v.ready = false;
          controls();
          await load(history.state);
        } else if (error.status === 422 && error.message.includes('Open Models')) {
          notice(said);
          openModels();
        } else if (refused(error)) tell(said);
        else notice(said, () => { input.focus(); follow(v); });
        if (v.s.key !== 'new') schedule(v, 4000);
      } else {
        follow(v);
      }
    }
    if (!mobile.matches && !dialog.open) input.focus();
  }
};

let generation = 0;
async function load(route, method = 'replaceState') {
  const id = ++generation;
  try {
    const data = await api('workspace');
    if (id !== generation) return;
    const project = route?.project
      ? data.projects.find(p => p.id === route.project)
      : data.projects[0];
    workspace = data;
    if (!project) {
      unavailable(route, method, 'The selected project folder is unavailable.', data.projects);
      return;
    }
    theme(activeProfile()?.theme || 'eclipse');
    for (const p of data.projects) for (const s of p.sessions) {
      if (s.running || ['running', 'stopping', 'waiting'].includes(prefs(p, s).state)) watchElsewhere(p, s, s.running ? {state: 'running'} : null);
    }
    select(project, route?.project === project.id ? route.session : undefined, method);
  } catch (err) {
    if (id !== generation) return;
    unavailable(route, method, err.message, []);
  }
}

function unavailable(route, method, reason, projects) {
  if (view) { clearTimeout(view.timer); view.epoch++; }
  view = null;
  modelsData = null;
  input.value = '';
  input.disabled = $('send').disabled = $('new-session').disabled = true;
  $('menu-folder').disabled = true;
  $('menu-project').textContent = 'Workspace unavailable';
  $('menu-project').title = route?.folder || route?.project || '';
  $('menu').setAttribute('aria-label', 'Open sidebar · workspace unavailable');
  $('subtitle').textContent = 'Workspace unavailable';
  openPanel('Folder unavailable');
  $('close').disabled = true;
  dialog.oncancel = e => e.preventDefault();
  panel.append(element('p', reason), element('p', route?.folder || route?.project || '', 'meta'),
    button('Retry', () => load(route, method)));
  if (projects.length) panel.append(element('h3', 'Choose project'));
  for (const p of projects) panel.append(button(p.root, () => select(p, prefs(p).last)));
}

window.onpopstate = e => load(e.state);
navigation(!mobile.matches);
load(history.state);
mobile.addEventListener('change', () => { if (view) controls(); });
