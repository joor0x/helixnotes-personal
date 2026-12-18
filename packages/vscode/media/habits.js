// The habit grid: one row per habit, one column per day. Clicking a cell marks or unmarks
// the day; the extension writes it to the note's `entries` frontmatter and sends the list back.
(function () {
  const vscode = acquireVsCodeApi();
  const root = document.getElementById('root');
  const MAX_DAYS = 21;

  let state = null;
  /** Days back from today of the last column shown. */
  let offset = 0;
  let width = 0;
  let today = localDate(new Date());

  function localDate(date) {
    const pad = (value) => String(value).padStart(2, '0');
    return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
  }
  function parse(date) {
    const [year, month, day] = date.split('-').map(Number);
    return new Date(year, month - 1, day);
  }
  function addDays(date, amount) {
    const value = parse(date);
    return localDate(new Date(value.getFullYear(), value.getMonth(), value.getDate() + amount));
  }
  function streak(entries) {
    const done = new Set(entries);
    let cursor = done.has(today) ? today : addDays(today, -1);
    let count = 0;
    while (done.has(cursor)) {
      count += 1;
      cursor = addDays(cursor, -1);
    }
    return count;
  }
  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }
  function button(className, label, onClick, title) {
    const node = el('button', className, label);
    node.type = 'button';
    if (title) {
      node.title = title;
      node.setAttribute('aria-label', title);
    }
    node.addEventListener('click', onClick);
    return node;
  }

  function render() {
    if (!state) return;
    const { habits, folder, strings, locale } = state;
    const compact = width < 430;
    const wide = width >= 700;
    root.className = compact ? 'compact' : wide ? 'wide' : '';
    root.replaceChildren();

    if (!folder) {
      const empty = el('div', 'empty');
      empty.append(el('p', '', strings.noFolder), button('btn primary', strings.chooseFolder, () => vscode.postMessage({ type: 'setFolder' })));
      root.append(empty);
      return;
    }

    const nameWidth = compact ? 112 : 190;
    const cell = compact ? 26 : 30;
    const room = Math.floor((width - nameWidth - (compact ? 34 : wide ? 112 : 78)) / cell);
    const dayCount = Math.max(compact ? 5 : 7, Math.min(MAX_DAYS, room));
    const last = addDays(today, -offset);
    const weekday = new Intl.DateTimeFormat(locale, { weekday: 'narrow' });
    const days = Array.from({ length: dayCount }, (_, index) => {
      const date = addDays(last, index - dayCount + 1);
      const local = parse(date);
      return { date, day: local.getDate(), weekday: weekday.format(local), weekend: local.getDay() === 0 || local.getDay() === 6 };
    });

    const head = el('div', 'head');
    const range = new Intl.DateTimeFormat(locale, { day: 'numeric', month: 'short', year: 'numeric' });
    head.append(el('span', 'range', range.formatRange(parse(days[0].date), parse(days[days.length - 1].date))));
    const nav = el('div', 'nav');
    const earlier = button('btn', '‹', () => { offset += dayCount; render(); }, strings.earlier);
    const now = button('btn text', strings.today, () => { offset = 0; render(); });
    const later = button('btn', '›', () => { offset = Math.max(0, offset - dayCount); render(); }, strings.later);
    now.disabled = later.disabled = offset === 0;
    nav.append(earlier, now, later, button('btn text', `+ ${strings.newHabit}`, () => vscode.postMessage({ type: 'create' })));
    head.append(nav);
    root.append(head);

    if (habits.length === 0) {
      const empty = el('div', 'empty');
      empty.append(el('p', '', strings.empty));
      root.append(empty);
      return;
    }

    const table = el('table');
    const headRow = el('tr');
    headRow.append(el('th', 'name'));
    for (const day of days) {
      const th = el('th', `day${day.weekend ? ' weekend' : ''}${day.date === today ? ' today' : ''}`);
      th.title = day.date;
      th.append(el('span', 'weekday', day.weekday), el('span', '', String(day.day)));
      headRow.append(th);
    }
    if (!compact) {
      const th = el('th', 'streak', strings.streak);
      th.title = strings.streak;
      headRow.append(th);
    }
    const thead = el('thead');
    thead.append(headRow);
    const tbody = el('tbody');
    for (const habit of habits) {
      const done = new Set(habit.entries);
      const row = el('tr');
      const name = el('th', 'name');
      name.scope = 'row';
      name.append(button('link', habit.title, () => vscode.postMessage({ type: 'open', path: habit.path }), habit.title));
      row.append(name);
      for (const day of days) {
        const td = el('td', day.weekend ? 'weekend' : '');
        const tick = button(`tick${done.has(day.date) ? ' done' : ''}`, '', () => {
          // Show the change at once; the extension answers with what the note now holds.
          habit.entries = done.has(day.date) ? habit.entries.filter((entry) => entry !== day.date) : [...habit.entries, day.date];
          render();
          vscode.postMessage({ type: 'toggle', path: habit.path, date: day.date });
        }, `${habit.title} · ${day.date}`);
        tick.disabled = day.date > today;
        tick.setAttribute('aria-pressed', String(done.has(day.date)));
        td.append(tick);
        row.append(td);
      }
      if (!compact) row.append(el('td', 'streak', String(streak(habit.entries) || '')));
      tbody.append(row);
    }
    table.append(thead, tbody);
    const scroll = el('div', 'scroll');
    scroll.append(table);
    root.append(scroll);
  }

  window.addEventListener('message', (event) => {
    if (event.data && event.data.type === 'state') {
      state = event.data;
      render();
    }
  });
  new ResizeObserver(() => {
    const next = document.documentElement.clientWidth;
    if (next !== width) {
      width = next;
      render();
    }
  }).observe(document.documentElement);

  // A new day moves the grid on, also after the window slept through midnight.
  function refreshDay() {
    const now = new Date();
    if (localDate(now) !== today) {
      today = localDate(now);
      render();
    }
    const nextDay = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1);
    setTimeout(refreshDay, Math.min(nextDay.getTime() - now.getTime() + 1000, 3_600_000));
  }
  refreshDay();
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible' && localDate(new Date()) !== today) {
      today = localDate(new Date());
      render();
    }
  });

  width = document.documentElement.clientWidth;
  vscode.postMessage({ type: 'ready' });
})();
