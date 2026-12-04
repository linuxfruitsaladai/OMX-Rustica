(() => {
  'use strict';

  const $ = (selector, root = document) => root.querySelector(selector);
  const $$ = (selector, root = document) => Array.from(root.querySelectorAll(selector));

  const state = {
    config: null,
    providers: [],
    defaults: {},
    settingsProviders: [],
    chatList: [],
    files: [],
    chatId: null,
    messages: [],
    attachments: [],
    mode: 'balanced',
    selectedModel: '',
    streaming: false,
    view: 'chat',
  };

  const elements = {
    hero: $('#hero'),
    conversation: $('#conversation'),
    query: $('#query'),
    composer: $('#composer'),
    send: $('#send'),
    modeSwitch: $('#mode-switch'),
    modelPicker: $('#model-picker'),
    providerNote: $('#provider-note'),
    attachmentRow: $('#attachment-row'),
    historyPanel: $('#history-panel'),
    chatList: $('#chat-list'),
    historyEmpty: $('#history-empty'),
    discoverGrid: $('#discover-grid'),
    discoverEmpty: $('#discover-empty'),
    fileList: $('#file-list'),
    libraryEmpty: $('#library-empty'),
    settingsDialog: $('#settings-dialog'),
    settingsForm: $('#settings-form'),
    settingsStatus: $('#settings-status'),
    providerList: $('#provider-list'),
    toast: $('#toast'),
  };

  let toastTimer = 0;

  function toast(message, isError = false) {
    elements.toast.textContent = message;
    elements.toast.classList.toggle('is-error', isError);
    elements.toast.hidden = false;
    window.clearTimeout(toastTimer);
    toastTimer = window.setTimeout(() => { elements.toast.hidden = true; }, 4200);
  }

  async function fetchJson(url, options = {}) {
    const response = await fetch(url, options);
    const text = await response.text();
    let body = null;
    if (text) {
      try { body = JSON.parse(text); } catch { body = null; }
    }
    if (!response.ok) {
      const message = body && body.error ? body.error : response.status + ' ' + response.statusText;
      throw new Error(message);
    }
    return body;
  }

  function escapeHtml(value) {
    const replacements = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };
    return String(value == null ? '' : value).replace(/[&<>"']/g, (character) => replacements[character]);
  }

  function safeUrl(value) {
    if (!value) return '';
    try {
      const url = new URL(String(value), window.location.origin);
      if (url.protocol === 'http:' || url.protocol === 'https:') return url.href;
    } catch { }
    return '';
  }

  function safeImage(value) {
    if (!value) return '';
    const raw = String(value);
    if (/^data:image\//i.test(raw)) return raw;
    return safeUrl(raw);
  }

  function domainOf(value) {
    try { return new URL(value).hostname.replace(/^www\./, ''); } catch { return ''; }
  }

  function formatBytes(value) {
    const size = Number(value) || 0;
    if (size < 1024) return size + ' B';
    if (size < 1024 * 1024) return (size / 1024).toFixed(1) + ' KB';
    return (size / (1024 * 1024)).toFixed(1) + ' MB';
  }

  function formatNumber(value) {
    if (value == null || Number.isNaN(Number(value))) return '—';
    return Number(value).toLocaleString(undefined, { maximumFractionDigits: 2 });
  }

  function inlineFormat(text) {
    const code = [];
    let value = escapeHtml(text);
    value = value.replace(/`([^`]+)`/g, (match, inner) => {
      code.push('<code>' + inner + '</code>');
      return '@@C' + (code.length - 1) + '@@';
    });
    value = value.replace(/\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g, (match, label, url) => {
      return '<a href="' + url + '" target="_blank" rel="noopener noreferrer">' + label + '</a>';
    });
    value = value.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
    value = value.replace(/(^|[^*])\*([^*\n]+)\*/g, '$1<em>$2</em>');
    value = value.replace(/\[(\d+)\]/g, '<a class="cite" href="#source-$1">$1</a>');
    value = value.replace(/@@C(\d+)@@/g, (match, index) => code[Number(index)] || '');
    return value;
  }

  function renderMarkdown(raw) {
    const lines = String(raw || '').replace(/\r\n/g, '\n').split('\n');
    const output = [];
    let paragraph = [];
    let list = null;
    let code = null;
    const fence = '```';

    const flushParagraph = () => {
      if (!paragraph.length) return;
      output.push('<p>' + inlineFormat(paragraph.join(' ')) + '</p>');
      paragraph = [];
    };
    const closeList = () => {
      if (!list) return;
      output.push(list === 'ul' ? '</ul>' : '</ol>');
      list = null;
    };
    const closeBlocks = () => { flushParagraph(); closeList(); };

    for (const line of lines) {
      const trimmed = line.trim();
      if (code !== null) {
        if (trimmed.startsWith(fence)) {
          output.push('<pre><code>' + escapeHtml(code.join('\n')) + '</code></pre>');
          code = null;
        } else {
          code.push(line);
        }
        continue;
      }
      if (trimmed.startsWith(fence)) {
        closeBlocks();
        code = [];
        continue;
      }
      if (!trimmed) {
        closeBlocks();
        continue;
      }
      const heading = trimmed.match(/^(#{1,4})\s+(.*)$/);
      if (heading) {
        closeBlocks();
        const level = Math.min(heading[1].length + 1, 5);
        output.push('<h' + level + '>' + inlineFormat(heading[2]) + '</h' + level + '>');
        continue;
      }
      if (/^(-{3,}|\*{3,}|_{3,})$/.test(trimmed)) {
        closeBlocks();
        output.push('<hr />');
        continue;
      }
      if (/^>\s?/.test(trimmed)) {
        closeBlocks();
        output.push('<blockquote><p>' + inlineFormat(trimmed.replace(/^>\s?/, '')) + '</p></blockquote>');
        continue;
      }
      const unordered = trimmed.match(/^[-*+]\s+(.*)$/);
      if (unordered) {
        flushParagraph();
        if (list !== 'ul') { closeList(); output.push('<ul>'); list = 'ul'; }
        output.push('<li>' + inlineFormat(unordered[1]) + '</li>');
        continue;
      }
      const ordered = trimmed.match(/^\d+[.)]\s+(.*)$/);
      if (ordered) {
        flushParagraph();
        if (list !== 'ol') { closeList(); output.push('<ol>'); list = 'ol'; }
        output.push('<li>' + inlineFormat(ordered[1]) + '</li>');
        continue;
      }
      if (list) closeList();
      paragraph.push(trimmed);
    }
    if (code !== null) {
      output.push('<pre><code>' + escapeHtml(code.join('\n')) + '</code></pre>');
    }
    closeBlocks();
    return output.join('\n');
  }

  function scrollToBottom(force = false) {
    const distance = document.documentElement.scrollHeight - window.scrollY - window.innerHeight;
    if (force || distance < 260) {
      window.scrollTo({ top: document.documentElement.scrollHeight, behavior: 'smooth' });
    }
  }

  function createTurn(question) {
    const fragment = $('#turn-template').content.cloneNode(true);
    const root = $('.turn', fragment);
    const questionRow = $('.question-row', root);
    if (!question) questionRow.hidden = true;
    $('.question', root).textContent = question;
    $('.copy-question', root).addEventListener('click', () => {
      navigator.clipboard.writeText(question).then(() => toast('Question copied')).catch(() => toast('Could not copy', true));
    });
    elements.conversation.appendChild(fragment);
    elements.hero.hidden = true;
    elements.conversation.hidden = false;
    return {
      root,
      question,
      answerText: '',
      finished: false,
      renderQueued: false,
      statusEl: $('.status', root),
      statusText: $('.status-text', root),
      widgetsEl: $('.widgets', root),
      answerEl: $('.answer', root),
      mediaEl: $('.media', root),
      sourcesWrap: $('.sources-wrap', root),
      sourcesEl: $('.sources', root),
      metaEl: $('.answer-meta', root),
      followUpsEl: $('.follow-ups', root),
    };
  }

  function renderTurnAnswer(turn) {
    if (turn.renderQueued) return;
    turn.renderQueued = true;
    window.requestAnimationFrame(() => {
      turn.renderQueued = false;
      turn.answerEl.innerHTML = renderMarkdown(turn.answerText);
    });
  }

  function setStatus(turn, message) {
    if (!message) { turn.statusEl.hidden = true; return; }
    turn.statusEl.hidden = false;
    turn.statusText.textContent = message;
  }

  function setTurnSources(turn, sources) {
    turn.sourcesEl.replaceChildren();
    if (!Array.isArray(sources) || !sources.length) {
      turn.sourcesWrap.hidden = true;
      return;
    }
    sources.forEach((source, index) => {
      const item = document.createElement('li');
      item.id = 'source-' + (index + 1);
      const number = document.createElement('span');
      number.className = 'num';
      number.textContent = String(index + 1);
      const anchor = document.createElement('a');
      anchor.href = safeUrl(source.url) || '#';
      anchor.target = '_blank';
      anchor.rel = 'noopener noreferrer';
      anchor.textContent = source.title || source.url || 'Source';
      const domain = document.createElement('span');
      domain.className = 'domain';
      domain.textContent = domainOf(source.url);
      item.append(number, anchor);
      if (domain.textContent) item.append(domain);
      turn.sourcesEl.appendChild(item);
    });
    turn.sourcesWrap.hidden = false;
  }

  function widgetShell(title) {
    const card = document.createElement('div');
    card.className = 'widget-card';
    const head = document.createElement('div');
    head.className = 'widget-head';
    const heading = document.createElement('h4');
    heading.className = 'widget-title';
    heading.textContent = title || 'Widget';
    head.appendChild(heading);
    const body = document.createElement('div');
    card.append(head, body);
    return { card, body };
  }

  function weatherEmoji(icon) {
    const map = {
      'clear-day': '☀', 'clear-night': '☾', 'partly-cloudy-day': '⛅', 'partly-cloudy-night': '☁',
      'cloudy': '☁', 'fog': '≋', 'rainy-1': '🌦', 'rainy-2': '🌧', 'rainy-3': '🌧',
      'snowy-1': '🌨', 'snowy-2': '❄', 'snowy-3': '❄', 'thunderstorm': '⛈', 'windy': '💨',
    };
    return map[icon] || '◌';
  }

  function renderWeather(widget) {
    const data = widget.data || {};
    const current = data.current || {};
    const { card, body } = widgetShell(widget.title || 'Weather');
    const primary = document.createElement('div');
    primary.className = 'widget-primary';
    const icon = document.createElement('span');
    icon.style.fontSize = '30px';
    icon.textContent = weatherEmoji(current.icon);
    const big = document.createElement('span');
    big.className = 'widget-big';
    big.textContent = current.temperature == null ? '—' : formatNumber(current.temperature) + '°';
    const sub = document.createElement('span');
    sub.className = 'widget-sub';
    sub.textContent = [current.condition, current.unit, data.location].filter(Boolean).join(' · ');
    primary.append(icon, big, sub);
    body.appendChild(primary);
    const grid = document.createElement('div');
    grid.className = 'widget-grid';
    const stats = [];
    if (current.humidity != null) stats.push(['Humidity', formatNumber(current.humidity) + '%']);
    if (current.wind != null) stats.push(['Wind', formatNumber(current.wind) + ' ' + (current.wind_unit || '')]);
    if (Array.isArray(data.daily) && data.daily[0]) {
      stats.push(['High / low', formatNumber(data.daily[0].max) + '° / ' + formatNumber(data.daily[0].min) + '°']);
    }
    stats.forEach(([label, value]) => {
      const stat = document.createElement('div');
      stat.className = 'widget-stat';
      const name = document.createElement('span');
      name.textContent = label;
      const strong = document.createElement('strong');
      strong.textContent = value;
      stat.append(name, strong);
      grid.appendChild(stat);
    });
    body.appendChild(grid);
    if (Array.isArray(data.daily) && data.daily.length > 1) {
      const days = document.createElement('div');
      days.className = 'widget-grid';
      data.daily.slice(1, 5).forEach((day) => {
        const stat = document.createElement('div');
        stat.className = 'widget-stat';
        const name = document.createElement('span');
        name.textContent = day.date || '';
        const strong = document.createElement('strong');
        strong.textContent = weatherEmoji(day.icon) + ' ' + formatNumber(day.max) + '° / ' + formatNumber(day.min) + '°';
        stat.append(name, strong);
        days.appendChild(stat);
      });
      body.appendChild(days);
    }
    return card;
  }

  function renderStocks(widget) {
    const data = widget.data || {};
    const quotes = Array.isArray(data.quotes) ? data.quotes : [];
    const { card, body } = widgetShell(widget.title || 'Stocks');
    quotes.slice(0, 3).forEach((quote) => {
      const row = document.createElement('div');
      row.className = 'widget-primary';
      const symbol = document.createElement('span');
      symbol.className = 'widget-big';
      symbol.style.fontSize = '24px';
      symbol.textContent = quote.symbol || '—';
      const price = document.createElement('span');
      price.textContent = formatNumber(quote.price ?? quote.close);
      const change = Number(quote.change_percent ?? quote.changePercent);
      const delta = document.createElement('span');
      delta.className = Number.isFinite(change) ? (change >= 0 ? 'widget-up' : 'widget-down') : '';
      delta.textContent = Number.isFinite(change) ? (change >= 0 ? '+' : '') + change.toFixed(2) + '%' : '';
      row.append(symbol, price, delta);
      body.appendChild(row);
      if (quote.name) {
        const name = document.createElement('div');
        name.className = 'hint';
        name.textContent = quote.name;
        body.appendChild(name);
      }
    });
    const series = Array.isArray(data.series) ? data.series[0] : null;
    if (series && Array.isArray(series.values) && series.values.length > 1) {
      const values = series.values.map(Number).filter(Number.isFinite);
      const min = Math.min(...values);
      const max = Math.max(...values);
      const range = max - min || 1;
      const sparkline = document.createElement('div');
      sparkline.className = 'sparkline';
      values.forEach((value) => {
        const bar = document.createElement('i');
        bar.style.height = Math.max(8, ((value - min) / range) * 100) + '%';
        sparkline.appendChild(bar);
      });
      body.appendChild(sparkline);
      const rangeLabel = document.createElement('div');
      rangeLabel.className = 'hint';
      rangeLabel.textContent = '1M performance · ' + (series.symbol || '');
      body.appendChild(rangeLabel);
    }
    return card;
  }

  function renderCalculation(widget) {
    const data = widget.data || {};
    const { card, body } = widgetShell(widget.title || 'Calculation');
    const primary = document.createElement('div');
    primary.className = 'widget-primary';
    const big = document.createElement('span');
    big.className = 'widget-big';
    big.textContent = data.formatted || formatNumber(data.result);
    const sub = document.createElement('span');
    sub.className = 'widget-sub';
    sub.textContent = data.expression || '';
    primary.append(big, sub);
    body.appendChild(primary);
    return card;
  }

  function setTurnWidgets(turn, widgets) {
    turn.widgetsEl.replaceChildren();
    if (!Array.isArray(widgets)) return;
    widgets.forEach((widget) => {
      let card = null;
      if (widget.kind === 'weather') card = renderWeather(widget);
      else if (widget.kind === 'stocks') card = renderStocks(widget);
      else if (widget.kind === 'calculation') card = renderCalculation(widget);
      if (card) turn.widgetsEl.appendChild(card);
    });
  }

  function setTurnMedia(turn, media) {
    turn.mediaEl.replaceChildren();
    if (!Array.isArray(media)) return;
    media.slice(0, 12).forEach((item) => {
      const url = safeUrl(item.url);
      if (!url) return;
      const anchor = document.createElement('a');
      anchor.className = 'media-card' + (item.embed ? ' is-video' : '');
      anchor.href = url;
      anchor.target = '_blank';
      anchor.rel = 'noopener noreferrer';
      const image = safeImage(item.thumbnail || item.url);
      if (image) {
        const thumbnail = document.createElement('img');
        thumbnail.className = 'media-thumb';
        thumbnail.src = image;
        thumbnail.alt = '';
        thumbnail.loading = 'lazy';
        thumbnail.referrerPolicy = 'no-referrer';
        anchor.appendChild(thumbnail);
      }
      if (item.embed) {
        const play = document.createElement('span');
        play.className = 'play';
        play.textContent = '▶';
        anchor.appendChild(play);
      }
      const title = document.createElement('span');
      title.className = 'media-title';
      title.textContent = item.title || item.url;
      anchor.appendChild(title);
      turn.mediaEl.appendChild(anchor);
    });
  }

  function setAnswerMeta(turn, done) {
    const parts = [];
    if (done.provider) parts.push(done.provider);
    if (done.model) parts.push(done.model);
    if (done.elapsed_ms != null) parts.push(Math.round(done.elapsed_ms) + ' ms');
    if (!parts.length) return;
    turn.metaEl.hidden = false;
    turn.metaEl.textContent = parts.join(' · ');
  }

  function renderFollowUps(turn, suggestions) {
    turn.followUpsEl.replaceChildren();
    if (!Array.isArray(suggestions) || !suggestions.length) {
      turn.followUpsEl.hidden = true;
      return;
    }
    suggestions.slice(0, 4).forEach((suggestion) => {
      const button = document.createElement('button');
      button.type = 'button';
      button.textContent = suggestion;
      button.addEventListener('click', () => submitQuestion(suggestion));
      turn.followUpsEl.appendChild(button);
    });
    turn.followUpsEl.hidden = false;
  }

  function historyForRequest() {
    return state.messages
      .filter((message) => (message.role === 'user' || message.role === 'assistant') && message.content)
      .slice(-16)
      .map((message) => ({ role: message.role, content: message.content }));
  }

  function selectedModel() {
    const value = elements.modelPicker.value;
    if (!value) return null;
    try { return JSON.parse(value); } catch { return null; }
  }

  function parseDomains(value) {
    return String(value || '')
      .split(/[\s,]+/)
      .map((domain) => domain.trim().replace(/^https?:\/\//i, '').replace(/\/.*$/, '').toLowerCase())
      .filter(Boolean)
      .slice(0, 16);
  }

  function refreshModelPicker() {
    const previous = elements.modelPicker.value || state.selectedModel;
    elements.modelPicker.replaceChildren();
    let first = null;
    state.providers.forEach((provider) => {
      (provider.chat_models || []).forEach((model) => {
        if (!model) return;
        const pair = JSON.stringify({ provider: provider.id, model });
        if (!first) first = pair;
        const option = document.createElement('option');
        option.value = pair;
        option.textContent = (provider.name || provider.id) + ' — ' + model;
        elements.modelPicker.appendChild(option);
      });
    });
    if (!elements.modelPicker.options.length) {
      const option = document.createElement('option');
      option.value = '';
      option.textContent = 'No chat models configured';
      elements.modelPicker.appendChild(option);
      elements.modelPicker.disabled = true;
      state.selectedModel = '';
      return;
    }
    elements.modelPicker.disabled = false;
    const values = Array.from(elements.modelPicker.options).map((option) => option.value);
    const preferred = previous && values.includes(previous)
      ? previous
      : JSON.stringify({
          provider: state.defaults.chat_provider || state.providers[0].id,
          model: state.defaults.chat_model || (state.providers[0].chat_models || [])[0],
        });
    elements.modelPicker.value = values.includes(preferred) ? preferred : first;
    state.selectedModel = elements.modelPicker.value;
  }

  function updateProviderNote() {
    const providerId = state.defaults.chat_provider || '';
    const model = state.defaults.chat_model || '';
    if (!model) {
      elements.providerNote.textContent = 'No chat model configured';
      return;
    }
    const provider = state.providers.find((item) => item.id === providerId);
    elements.providerNote.textContent = (provider ? provider.name : providerId) + ' · ' + model;
  }

  function syncModeButtons() {
    $$('#mode-switch button').forEach((button) => {
      button.classList.toggle('is-active', button.dataset.mode === state.mode);
    });
    const settingsMode = $('#settings-mode');
    if (settingsMode) settingsMode.value = state.mode;
  }

  function setView(view) {
    state.view = view;
    $$('.nav-tab').forEach((tab) => tab.classList.toggle('is-active', tab.dataset.view === view));
    $('#chat-view').hidden = view !== 'chat';
    $('#discover-view').hidden = view !== 'discover';
    $('#library-view').hidden = view !== 'library';
    $('#composer-dock').hidden = view !== 'chat';
    elements.historyPanel.classList.remove('is-open');
    $('#history-toggle').setAttribute('aria-expanded', 'false');
    if (view === 'discover') $('#discover-input').focus();
    if (view === 'library') loadFiles().catch((error) => toast(error.message, true));
  }

  function newChat() {
    if (state.streaming) { toast('Wait for the current answer to finish'); return; }
    state.chatId = null;
    state.messages = [];
    state.attachments = [];
    renderAttachments();
    elements.conversation.replaceChildren();
    elements.conversation.hidden = true;
    elements.hero.hidden = false;
    elements.query.value = '';
    autoGrow();
    $$('.chat-item').forEach((item) => item.classList.remove('is-active'));
    setView('chat');
    elements.query.focus();
  }

  async function loadConfig() {
    const [config, providerData] = await Promise.all([
      fetchJson('/api/config'),
      fetchJson('/api/providers'),
    ]);
    state.config = config;
    state.providers = Array.isArray(providerData.providers) ? providerData.providers : [];
    state.defaults = providerData.defaults || config.defaults || {};
    state.mode = config.mode || state.mode;
    refreshModelPicker();
    updateProviderNote();
    syncModeButtons();
    applyCapabilityState();
  }

  function applyCapabilityState() {
    if (!state.config) return;
    const uploads = state.config.uploads || {};
    const enabled = !!uploads.enabled;
    $('#attach-button').disabled = !enabled;
    $('#attach-button').title = enabled ? 'Attach a document' : 'Uploads are disabled in settings';
    $('#library-input').disabled = !enabled;
    const media = state.config.media || {};
    $$('.chip-media').forEach((chip) => {
      chip.hidden = !media.enabled;
      if (!media.enabled) chip.classList.remove('is-on');
    });
  }

  async function loadChats() {
    try {
      const data = await fetchJson('/api/chats?limit=50');
      state.chatList = Array.isArray(data.chats) ? data.chats : [];
      renderChatList();
    } catch (error) {
      toast('Could not load history: ' + error.message, true);
    }
  }

  function renderChatList() {
    elements.chatList.replaceChildren();
    elements.historyEmpty.hidden = state.chatList.length > 0;
    state.chatList.forEach((chat) => {
      const fragment = $('#chat-item-template').content.cloneNode(true);
      const item = $('.chat-item', fragment);
      item.dataset.chatId = chat.id;
      if (chat.id === state.chatId) item.classList.add('is-active');
      $('.chat-title', item).textContent = chat.title || 'Untitled';
      $('.chat-open', item).addEventListener('click', () => loadChat(chat.id));
      $('.rename-chat', item).addEventListener('click', async () => {
        const title = window.prompt('Rename conversation', chat.title || '');
        if (title == null || !title.trim()) return;
        try {
          await fetchJson('/api/chats/' + encodeURIComponent(chat.id), {
            method: 'PATCH',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({ title: title.trim() }),
          });
          await loadChats();
        } catch (error) { toast(error.message, true); }
      });
      $('.delete-chat', item).addEventListener('click', async () => {
        if (!window.confirm('Delete this conversation?')) return;
        try {
          await fetchJson('/api/chats/' + encodeURIComponent(chat.id), { method: 'DELETE' });
          if (state.chatId === chat.id) newChat();
          await loadChats();
        } catch (error) { toast(error.message, true); }
      });
      elements.chatList.appendChild(fragment);
    });
  }

  async function loadChat(id) {
    if (state.streaming) { toast('Wait for the current answer to finish'); return; }
    try {
      const data = await fetchJson('/api/chats/' + encodeURIComponent(id));
      state.chatId = data.chat.id;
      state.messages = [];
      state.attachments = [];
      renderAttachments();
      elements.conversation.replaceChildren();
      elements.conversation.hidden = false;
      elements.hero.hidden = true;
      let current = null;
      for (const message of data.messages || []) {
        if (message.role === 'user') {
          current = createTurn(message.content);
          state.messages.push({ role: 'user', content: message.content });
        } else if (message.role === 'assistant') {
          if (!current) current = createTurn('');
          current.answerText = message.content || '';
          renderTurnAnswer(current);
          setTurnSources(current, message.sources);
          setTurnWidgets(current, message.widgets);
          setTurnMedia(current, message.media);
          state.messages.push({ role: 'assistant', content: message.content || '' });
        }
      }
      renderChatList();
      setView('chat');
      scrollToBottom(true);
    } catch (error) { toast(error.message, true); }
  }

  async function readSse(response, onEvent) {
    if (!response.body) throw new Error('Streaming is not supported by this browser');
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buffer = '';
    for (;;) {
      const result = await reader.read();
      if (result.done) break;
      buffer += decoder.decode(result.value, { stream: true });
      buffer = buffer.replace(/\r\n/g, '\n');
      let index = buffer.indexOf('\n\n');
      while (index >= 0) {
        const frame = buffer.slice(0, index);
        buffer = buffer.slice(index + 2);
        handleSseFrame(frame, onEvent);
        index = buffer.indexOf('\n\n');
      }
    }
    if (buffer.trim()) handleSseFrame(buffer, onEvent);
  }

  function handleSseFrame(frame, onEvent) {
    let event = 'message';
    const data = [];
    frame.split('\n').forEach((line) => {
      if (line.startsWith('event:')) event = line.slice(6).trim();
      else if (line.startsWith('data:')) data.push(line.slice(5).trimStart());
    });
    if (!data.length) return;
    let parsed = null;
    try { parsed = JSON.parse(data.join('\n')); } catch { return; }
    onEvent(event, parsed);
  }

  async function loadSuggestions(turn) {
    try {
      const data = await fetchJson('/api/suggestions', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ history: historyForRequest(), chat_model: selectedModel() }),
      });
      renderFollowUps(turn, data.suggestions);
    } catch { }
  }

  function handleStreamEvent(turn, event, data) {
    if (event === 'status') {
      setStatus(turn, data.message || '');
    } else if (event === 'sources') {
      setTurnSources(turn, data.sources);
    } else if (event === 'widgets') {
      setTurnWidgets(turn, data.widgets);
    } else if (event === 'media') {
      setTurnMedia(turn, data.media);
    } else if (event === 'token') {
      turn.answerText += data.text || '';
      renderTurnAnswer(turn);
    } else if (event === 'done') {
      if (data.answer) turn.answerText = data.answer;
      turn.answerEl.innerHTML = renderMarkdown(turn.answerText);
      setTurnSources(turn, data.sources);
      setTurnWidgets(turn, data.widgets);
      setTurnMedia(turn, data.media);
      setAnswerMeta(turn, data);
      setStatus(turn, '');
      if (!turn.finished) {
        turn.finished = true;
        state.messages.push({ role: 'assistant', content: turn.answerText });
        loadChats();
        loadSuggestions(turn);
      }
    } else if (event === 'error') {
      showTurnError(turn, data.message || 'The answer failed');
    }
  }

  function showTurnError(turn, message) {
    setStatus(turn, '');
    const paragraph = document.createElement('p');
    paragraph.style.color = 'var(--danger)';
    paragraph.textContent = 'Something went wrong: ' + message;
    turn.answerEl.appendChild(paragraph);
    toast(message, true);
  }

  async function submitQuestion(override) {
    if (state.streaming) { toast('An answer is already in progress'); return; }
    const text = (override == null ? elements.query.value : override).trim();
    if (!text) return;
    const fileIds = state.attachments.map((file) => file.id);
    state.attachments = [];
    renderAttachments();
    setView('chat');
    elements.query.value = '';
    autoGrow();
    const turn = createTurn(text);
    const history = historyForRequest();
    state.messages.push({ role: 'user', content: text });
    state.streaming = true;
    elements.send.disabled = true;
    setStatus(turn, 'Understanding your question…');
    scrollToBottom(true);

    const payload = {
      message: text,
      history,
      mode: state.mode,
      sources: $$('#source-row .chip[data-source].is-on').map((chip) => chip.dataset.source),
      media: $$('#source-row .chip[data-media].is-on').map((chip) => chip.dataset.media),
      domains: parseDomains($('#domains').value),
      skip_search: false,
      chat_id: state.chatId,
      files: fileIds,
    };
    const model = selectedModel();
    if (model) payload.chat_model = model;

    try {
      const response = await fetch('/api/chat', {
        method: 'POST',
        headers: { 'content-type': 'application/json', accept: 'text/event-stream' },
        body: JSON.stringify(payload),
      });
      if (!response.ok) {
        let message = response.status + ' ' + response.statusText;
        try { const body = await response.json(); if (body.error) message = body.error; } catch { }
        throw new Error(message);
      }
      const chatId = response.headers.get('x-chat-id');
      if (chatId) state.chatId = chatId;
      await readSse(response, (event, data) => handleStreamEvent(turn, event, data));
      if (!turn.finished && !turn.answerText) {
        showTurnError(turn, 'the stream ended without an answer');
      }
    } catch (error) {
      showTurnError(turn, error.message);
    } finally {
      state.streaming = false;
      elements.send.disabled = false;
      setStatus(turn, '');
      await loadChats();
    }
  }

  function autoGrow() {
    elements.query.style.height = 'auto';
    elements.query.style.height = Math.min(elements.query.scrollHeight, 160) + 'px';
  }

  function renderAttachments() {
    elements.attachmentRow.replaceChildren();
    if (!state.attachments.length) {
      elements.attachmentRow.hidden = true;
      return;
    }
    elements.attachmentRow.hidden = false;
    state.attachments.forEach((file, index) => {
      const pill = document.createElement('span');
      pill.className = 'attachment-pill';
      const name = document.createElement('span');
      name.textContent = file.name;
      const remove = document.createElement('button');
      remove.type = 'button';
      remove.setAttribute('aria-label', 'Remove attachment');
      remove.textContent = '×';
      remove.addEventListener('click', () => {
        state.attachments.splice(index, 1);
        renderAttachments();
      });
      pill.append(name, remove);
      elements.attachmentRow.appendChild(pill);
    });
  }

  async function uploadFiles(fileList) {
    const files = Array.from(fileList || []);
    if (!files.length) return;
    if (state.config && state.config.uploads && !state.config.uploads.enabled) {
      toast('Uploads are disabled in settings', true);
      return;
    }
    const form = new FormData();
    files.forEach((file) => form.append('file', file));
    toast('Uploading ' + files.length + (files.length === 1 ? ' file…' : ' files…'));
    try {
      const data = await fetchJson('/api/uploads', { method: 'POST', body: form });
      const records = Array.isArray(data.files) ? data.files : [];
      records.forEach((record) => {
        if (!state.attachments.some((file) => file.id === record.id)) state.attachments.push(record);
      });
      renderAttachments();
      toast('Added ' + records.length + ' document' + (records.length === 1 ? '' : 's'));
      await loadFiles();
    } catch (error) {
      toast('Upload failed: ' + error.message, true);
    }
  }

  async function loadFiles() {
    try {
      const data = await fetchJson('/api/uploads');
      state.files = Array.isArray(data.files) ? data.files : [];
      renderFiles();
    } catch (error) { toast('Could not load library: ' + error.message, true); }
  }

  function renderFiles() {
    elements.fileList.replaceChildren();
    elements.libraryEmpty.hidden = state.files.length > 0;
    state.files.forEach((file) => {
      const fragment = $('#file-item-template').content.cloneNode(true);
      const item = $('.file-item', fragment);
      $('.file-name', item).textContent = file.name;
      const detail = [formatBytes(file.size), file.chars + ' chars', file.chunks + ' chunks'];
      const date = new Date(file.created_at * 1000);
      if (!Number.isNaN(date.getTime())) detail.push(date.toLocaleDateString());
      $('.file-detail', item).textContent = detail.join(' · ');
      $('.file-icon', item).textContent = (file.mime || '').includes('pdf') ? 'PDF' : (file.mime || '').includes('image') ? 'IMG' : 'DOC';
      $('.attach-file', item).addEventListener('click', () => {
        if (!state.attachments.some((attached) => attached.id === file.id)) {
          state.attachments.push(file);
          renderAttachments();
        }
        setView('chat');
        elements.query.focus();
        toast('Attached ' + file.name);
      });
      $('.delete-file', item).addEventListener('click', async () => {
        if (!window.confirm('Delete this document?')) return;
        try {
          await fetchJson('/api/uploads/' + encodeURIComponent(file.id), { method: 'DELETE' });
          state.attachments = state.attachments.filter((attached) => attached.id !== file.id);
          renderAttachments();
          await loadFiles();
        } catch (error) { toast(error.message, true); }
      });
      elements.fileList.appendChild(fragment);
    });
  }

  async function runDiscover(event) {
    event.preventDefault();
    const input = $('#discover-input');
    const topic = input.value.trim();
    if (!topic) return;
    const button = $('#discover-form button');
    button.disabled = true;
    elements.discoverGrid.replaceChildren();
    elements.discoverEmpty.hidden = false;
    elements.discoverEmpty.textContent = 'Reading across the web…';
    try {
      const data = await fetchJson('/api/discover', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ topic, preview: false }),
      });
      const items = Array.isArray(data.items) ? data.items : [];
      elements.discoverGrid.replaceChildren();
      elements.discoverEmpty.hidden = items.length > 0;
      if (!items.length) elements.discoverEmpty.textContent = 'No stories found. Try another topic.';
      items.forEach((item) => {
        const fragment = $('#discover-card-template').content.cloneNode(true);
        const card = $('.discover-card', fragment);
        const link = $('.discover-link', card);
        link.href = safeUrl(item.url) || '#';
        $('.discover-source', card).textContent = domainOf(item.url);
        $('.discover-card h3', card).textContent = item.title || item.url;
        $('.discover-card p', card).textContent = item.snippet || '';
        $('.ask-discover', card).addEventListener('click', () => submitQuestion(item.title || 'Tell me more'));
        elements.discoverGrid.appendChild(fragment);
      });
    } catch (error) {
      elements.discoverEmpty.textContent = 'Discover failed: ' + error.message;
      elements.discoverEmpty.hidden = false;
    } finally {
      button.disabled = false;
    }
  }

  function field(label, value, onInput, type = 'text', placeholder = '') {
    const wrapper = document.createElement('label');
    wrapper.className = 'field';
    const caption = document.createElement('span');
    caption.textContent = label;
    const input = document.createElement(type === 'textarea' ? 'textarea' : 'input');
    if (type !== 'textarea') input.type = type;
    input.value = value == null ? '' : value;
    input.placeholder = placeholder;
    input.addEventListener('input', () => onInput(input.value));
    wrapper.append(caption, input);
    return wrapper;
  }

  const providerBaseUrls = {
    openai: 'https://api.openai.com/v1',
    anthropic: 'https://api.anthropic.com',
    gemini: 'https://generativelanguage.googleapis.com/v1beta',
    ollama: 'http://127.0.0.1:11434/v1',
    lmstudio: 'http://127.0.0.1:1234/v1',
    lemonade: 'http://127.0.0.1:13305/api/v1',
    custom: 'http://127.0.0.1:8080/v1',
  };

  function renderProviderSettings() {
    elements.providerList.replaceChildren();
    state.settingsProviders.forEach((provider, index) => {
      const card = document.createElement('div');
      card.className = 'provider-card';
      const head = document.createElement('div');
      head.className = 'provider-card-head';
      const title = document.createElement('strong');
      title.textContent = provider.name || 'Provider';
      const actions = document.createElement('span');
      actions.className = 'provider-actions';
      const discover = document.createElement('button');
      discover.type = 'button';
      discover.className = 'mini-button';
      discover.textContent = 'Load models';
      discover.addEventListener('click', async () => {
        if (!state.providers.some((saved) => saved.id === provider.id)) {
          toast('Save this provider first, then load its models');
          return;
        }
        discover.disabled = true;
        discover.textContent = 'Loading…';
        try {
          const data = await fetchJson('/api/providers/' + encodeURIComponent(provider.id) + '/models');
          const models = Array.isArray(data.models) ? data.models : [];
          if (!models.length) {
            toast('The provider returned no models');
          } else {
            provider.chat_models = models;
            if (!provider.embedding_models.length) provider.embedding_models = models;
            renderProviderSettings();
            refreshDefaultSelects();
            toast('Loaded ' + models.length + ' model' + (models.length === 1 ? '' : 's'));
          }
        } catch (error) {
          toast('Could not load models: ' + error.message, true);
        } finally {
          discover.disabled = false;
          discover.textContent = 'Load models';
        }
      });
      const remove = document.createElement('button');
      remove.type = 'button';
      remove.className = 'mini-button danger';
      remove.textContent = 'Remove';
      remove.addEventListener('click', () => {
        state.settingsProviders.splice(index, 1);
        renderProviderSettings();
        refreshDefaultSelects();
      });
      actions.append(discover, remove);
      head.append(title, actions);
      card.appendChild(head);
      const idHint = document.createElement('p');
      idHint.className = 'hint';
      idHint.textContent = 'id: ' + provider.id;
      card.appendChild(idHint);
      const grid = document.createElement('div');
      grid.className = 'field-grid';
      grid.appendChild(field('Name', provider.name, (value) => {
        provider.name = value;
        title.textContent = value || 'Provider';
        refreshDefaultSelects();
      }));
      const typeField = document.createElement('label');
      typeField.className = 'field';
      const typeLabel = document.createElement('span');
      typeLabel.textContent = 'Type';
      const select = document.createElement('select');
      ['openai', 'anthropic', 'gemini', 'ollama', 'lmstudio', 'lemonade', 'custom'].forEach((kind) => {
        const option = document.createElement('option');
        option.value = kind;
        option.textContent = kind;
        select.appendChild(option);
      });
      select.value = provider.type || 'openai';
      select.addEventListener('change', () => {
        provider.type = select.value;
        if (!provider.base_url || Object.values(providerBaseUrls).includes(provider.base_url)) {
          provider.base_url = providerBaseUrls[select.value] || '';
          const urlInput = $('input[data-field="base_url"]', card);
          if (urlInput) urlInput.value = provider.base_url;
        }
      });
      typeField.append(typeLabel, select);
      grid.appendChild(typeField);
      const baseField = field('Base URL', provider.base_url, (value) => { provider.base_url = value; }, 'text', 'http://127.0.0.1:11434/v1');
      $('input', baseField).dataset.field = 'base_url';
      grid.appendChild(baseField);
      card.appendChild(grid);
      const key = field('API key', '', (value) => { provider.api_key = value; }, 'password',
        provider.has_key ? 'Saved key — leave blank to keep' : 'Optional for local servers');
      $('input', key).dataset.field = 'api_key';
      card.appendChild(key);
      card.appendChild(field('Chat models', (provider.chat_models || []).join(', '), (value) => {
        provider.chat_models = value.split(',').map((item) => item.trim()).filter(Boolean);
        refreshDefaultSelects();
      }, 'text', 'llama3.2, qwen2.5'));
      card.appendChild(field('Embedding models', (provider.embedding_models || []).join(', '), (value) => {
        provider.embedding_models = value.split(',').map((item) => item.trim()).filter(Boolean);
        refreshDefaultSelects();
      }, 'text', 'nomic-embed-text'));
      elements.providerList.appendChild(card);
    });
  }

  function modelOptions(kind) {
    const options = [];
    state.settingsProviders.forEach((provider) => {
      (provider[kind] || []).forEach((model) => {
        if (model) options.push({ value: JSON.stringify({ provider: provider.id, model }), label: (provider.name || provider.id) + ' — ' + model });
      });
    });
    return options;
  }

  function refreshDefaultSelects(preserve = true) {
    const chat = $('#settings-chat-model');
    const embedding = $('#settings-embedding-model');
    if (!chat || !embedding) return;
    const previousChat = preserve ? chat.value : '';
    const previousEmbedding = preserve ? embedding.value : '';
    chat.replaceChildren();
    embedding.replaceChildren();
    const automaticChat = document.createElement('option');
    automaticChat.value = '';
    automaticChat.textContent = 'Automatic';
    chat.appendChild(automaticChat);
    modelOptions('chat_models').forEach((item) => {
      const option = document.createElement('option');
      option.value = item.value;
      option.textContent = item.label;
      chat.appendChild(option);
    });
    const automaticEmbedding = document.createElement('option');
    automaticEmbedding.value = '';
    automaticEmbedding.textContent = 'Automatic';
    embedding.appendChild(automaticEmbedding);
    modelOptions('embedding_models').forEach((item) => {
      const option = document.createElement('option');
      option.value = item.value;
      option.textContent = item.label;
      embedding.appendChild(option);
    });
    const pick = (select, previousValue, providerId, model) => {
      const values = Array.from(select.options).map((option) => option.value);
      if (previousValue && values.includes(previousValue)) { select.value = previousValue; return; }
      if (providerId && model) {
        const value = JSON.stringify({ provider: providerId, model });
        if (values.includes(value)) { select.value = value; return; }
      }
      select.value = '';
    };
    pick(chat, previousChat, state.defaults.chat_provider, state.defaults.chat_model);
    pick(embedding, previousEmbedding, state.defaults.embedding_provider, state.defaults.embedding_model);
  }

  async function openSettings() {
    try {
      if (!state.config) await loadConfig();
      state.settingsProviders = state.providers.map((provider) => ({
        id: provider.id,
        name: provider.name,
        type: provider.type,
        base_url: provider.base_url,
        api_key: '',
        chat_models: (provider.chat_models || []).slice(),
        embedding_models: (provider.embedding_models || []).slice(),
        has_key: provider.has_key,
      }));
      $('#settings-mode').value = state.mode;
      $('#settings-instructions').value = (state.config.defaults && state.config.defaults.system_instructions) || '';
      const widgets = state.config.widgets || {};
      const uploads = state.config.uploads || {};
      const media = state.config.media || {};
      $('#settings-media').checked = !!media.enabled;
      $('#settings-uploads').checked = !!uploads.enabled;
      $('#settings-widgets').checked = !!widgets.enabled;
      $('#settings-weather').checked = !!widgets.weather;
      $('#settings-stocks').checked = !!widgets.stocks;
      $('#settings-calculations').checked = !!widgets.calculations;
      renderProviderSettings();
      refreshDefaultSelects(false);
      elements.settingsStatus.textContent = '';
      elements.settingsStatus.classList.remove('is-error');
      elements.settingsDialog.showModal();
    } catch (error) { toast(error.message, true); }
  }

  async function saveSettings(event) {
    event.preventDefault();
    const parsePair = (value) => {
      if (!value) return null;
      try { return JSON.parse(value); } catch { return null; }
    };
    const chatPair = parsePair($('#settings-chat-model').value);
    const embeddingPair = parsePair($('#settings-embedding-model').value);
    const providers = state.settingsProviders.map((provider) => ({
      id: provider.id,
      name: provider.name.trim(),
      type: provider.type,
      base_url: provider.base_url.trim(),
      api_key: provider.api_key || '',
      chat_models: (provider.chat_models || []).filter(Boolean),
      embedding_models: (provider.embedding_models || []).filter(Boolean),
      default_chat_model: (provider.chat_models || [])[0] || null,
      default_embedding_model: (provider.embedding_models || [])[0] || null,
    }));
    const payload = {
      mode: $('#settings-mode').value,
      system_instructions: $('#settings-instructions').value,
      providers,
      chat_provider: chatPair ? chatPair.provider : '',
      chat_model: chatPair ? chatPair.model : '',
      embedding_provider: embeddingPair ? embeddingPair.provider : '',
      embedding_model: embeddingPair ? embeddingPair.model : '',
      media_enabled: $('#settings-media').checked,
      uploads_enabled: $('#settings-uploads').checked,
      widgets_enabled: $('#settings-widgets').checked,
      weather_enabled: $('#settings-weather').checked,
      stocks_enabled: $('#settings-stocks').checked,
      calculations_enabled: $('#settings-calculations').checked,
    };
    elements.settingsStatus.textContent = 'Saving…';
    elements.settingsStatus.classList.remove('is-error');
    try {
      const config = await fetchJson('/api/settings', {
        method: 'PUT',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(payload),
      });
      state.config = config;
      state.providers = Array.isArray(config.providers) ? config.providers : state.providers;
      state.defaults = config.defaults || state.defaults;
      state.mode = config.mode || state.mode;
      refreshModelPicker();
      updateProviderNote();
      syncModeButtons();
      applyCapabilityState();
      elements.settingsStatus.textContent = 'Saved';
      window.setTimeout(() => { if (elements.settingsDialog.open) elements.settingsDialog.close(); }, 500);
    } catch (error) {
      elements.settingsStatus.textContent = error.message;
      elements.settingsStatus.classList.add('is-error');
    }
  }

  function bindEvents() {
    $$('.nav-tab').forEach((tab) => tab.addEventListener('click', () => setView(tab.dataset.view)));
    $('#new-chat').addEventListener('click', newChat);
    $('#new-chat-side').addEventListener('click', newChat);
    document.querySelector('.brand').addEventListener('click', (event) => { event.preventDefault(); newChat(); });
    $('#history-toggle').addEventListener('click', () => {
      const open = elements.historyPanel.classList.toggle('is-open');
      $('#history-toggle').setAttribute('aria-expanded', String(open));
    });
    elements.composer.addEventListener('submit', (event) => {
      event.preventDefault();
      submitQuestion();
    });
    elements.query.addEventListener('input', autoGrow);
    elements.query.addEventListener('keydown', (event) => {
      if (event.key === 'Enter' && !event.shiftKey) {
        event.preventDefault();
        submitQuestion();
      }
    });
    $$('.suggestions button').forEach((button) => {
      button.addEventListener('click', () => submitQuestion(button.dataset.prompt));
    });
    $$('.chip').forEach((chip) => {
      chip.addEventListener('click', () => chip.classList.toggle('is-on'));
    });
    elements.modelPicker.addEventListener('change', () => { state.selectedModel = elements.modelPicker.value; });
    $$('#mode-switch button').forEach((button) => {
      button.addEventListener('click', () => {
        state.mode = button.dataset.mode;
        syncModeButtons();
      });
    });
    $('#attach-button').addEventListener('click', () => $('#attach-input').click());
    $('#attach-input').addEventListener('change', (event) => {
      uploadFiles(event.target.files);
      event.target.value = '';
    });
    $('#library-input').addEventListener('change', (event) => {
      uploadFiles(event.target.files);
      event.target.value = '';
    });
    const drop = $('#library-drop');
    ['dragenter', 'dragover'].forEach((name) => drop.addEventListener(name, (event) => {
      event.preventDefault();
      drop.classList.add('is-over');
    }));
    ['dragleave', 'drop'].forEach((name) => drop.addEventListener(name, (event) => {
      event.preventDefault();
      drop.classList.remove('is-over');
    }));
    drop.addEventListener('drop', (event) => uploadFiles(event.dataTransfer.files));
    $('#discover-form').addEventListener('submit', runDiscover);
    $('#open-settings').addEventListener('click', openSettings);
    $('#settings-close').addEventListener('click', () => elements.settingsDialog.close());
    $('#settings-cancel').addEventListener('click', () => elements.settingsDialog.close());
    $('#rerun-setup').addEventListener('click', () => {
      window.location.href = '/setup';
    });
    elements.settingsForm.addEventListener('submit', saveSettings);
    $('#add-provider').addEventListener('click', () => {
      state.settingsProviders.push({
        id: 'local-' + Date.now().toString(36),
        name: 'Local provider',
        type: 'openai',
        base_url: 'http://127.0.0.1:11434/v1',
        api_key: '',
        chat_models: [],
        embedding_models: [],
        has_key: false,
      });
      renderProviderSettings();
      refreshDefaultSelects();
    });
  }

  async function init() {
    bindEvents();
    syncModeButtons();
    try {
      await loadConfig();
      await loadChats();
    } catch (error) {
      toast('Rustica is not ready: ' + error.message, true);
    }
  }

  init();
})();
