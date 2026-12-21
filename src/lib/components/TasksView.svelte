<script lang="ts">
	import { t as ui, label as uiLabel, locale } from '$lib/i18n';
	import { onMount } from 'svelte';
	import { listen } from '@tauri-apps/api/event';
	import { getTasks, setTasksInbox } from '$lib/api';
	import { debounce } from '$lib/utils/debounce';
	import { tasksLayout, tasksHideCompleted, tasksOnlyFlagged, tasksSort, appConfig, activeVaultConfig } from '$lib/stores/app';
	import { isAndroid, isMobile } from '$lib/platform';
	import type { TaskItem, FileEvent } from '$lib/types';
	import { isCurrentVaultEvent } from '$lib/utils/note-list-updates';
	import { formatLocalDate } from '$lib/utils/time';
	import TimeSelect from './TimeSelect.svelte';
	import DateSelect from './DateSelect.svelte';
	import { REPEAT_PRESETS, repeatLabel, repeatLabelsFrom } from '$lib/utils/task-recurrence';
	import { buildAgenda, daysBetween } from '$lib/utils/task-agenda';
	import { parseQuickTask } from '$lib/utils/task-quick-add';
	import { keepInView } from '$lib/utils/keep-in-view';
	import { matchesTaskDueFilter, formatLocalTime, taskDueKey, isTaskOverdue, matchesTaskTag, collectTaskTags, composeDue, type TaskDueFilter } from '$lib/utils/task-filter';

	let { onOpenTask = (_t: TaskItem) => {}, onToggleTask = async (_t: TaskItem) => {}, onSetTaskPriority = async (_t: TaskItem, _p: string | null) => {}, onSetTaskDue = async (_t: TaskItem, _d: string | null) => {}, onSetTaskRemind = async (_t: TaskItem, _r: string | null) => {}, onSetTaskRepeat = async (_t: TaskItem, _r: string | null) => {}, onAddTask = async (_text: string): Promise<string | null> => null }: {
		onOpenTask?: (t: TaskItem) => void;
		onToggleTask?: (t: TaskItem) => Promise<void>;
		onSetTaskPriority?: (t: TaskItem, p: string | null) => Promise<void>;
		onSetTaskDue?: (t: TaskItem, d: string | null) => Promise<void>;
		onSetTaskRemind?: (t: TaskItem, r: string | null) => Promise<void>;
		onSetTaskRepeat?: (t: TaskItem, r: string | null) => Promise<void>;
		/** Write a new task to the vault's inbox note; resolves to that note's path. */
		onAddTask?: (text: string) => Promise<string | null>;
	} = $props();

	let tasks = $state<TaskItem[]>([]);
	let loading = $state(true);
	let taskQuery = $state('');
	let unlisten: (() => void) | null = null;
	let disposed = false;
	let fullLoad = 0;
	let revision = 0;
	const noteRevisions = new Map<string, number>();

	async function load() {
		if (disposed) return;
		const request = ++fullLoad;
		const startedAt = revision;
		try {
			const loaded = await getTasks();
			if (disposed || request !== fullLoad) return;
			// Keep per-note updates/removals that arrived during the full scan.
			const changedPaths = new Set(
				[...noteRevisions].filter(([, changedAt]) => changedAt > startedAt).map(([path]) => path),
			);
			tasks = [
				...loaded.filter((task) => !changedPaths.has(task.note_path)),
				...tasks.filter((task) => changedPaths.has(task.note_path)),
			];
		} catch (e) {
			console.error('Failed to load tasks:', e);
		} finally {
			if (!disposed && request === fullLoad) loading = false;
		}
	}

	async function loadNote(path: string) {
		if (disposed) return;
		const request = ++revision;
		const generation = fullLoad;
		noteRevisions.set(path, request);
		try {
			const loaded = await getTasks(path);
			if (disposed || generation !== fullLoad || noteRevisions.get(path) !== request) return;
			tasks = [...tasks.filter((task) => task.note_path !== path), ...loaded];
		} catch (e) {
			console.error('Failed to refresh note tasks:', e);
		}
	}

	const debouncedLoad = debounce(load, 400);

	function handleFileChange(event: FileEvent) {
		if (disposed || !isCurrentVaultEvent(event, $appConfig?.active_vault ?? null)) return;
		if (event.event_type === 'remove') {
			const isDescendant = (path: string) =>
				path.startsWith(event.path + '/') || path.startsWith(event.path + '\\');
			const removedPaths = new Set([
				event.path,
				...tasks.filter((task) => isDescendant(task.note_path)).map((task) => task.note_path),
				...[...noteRevisions.keys()].filter(isDescendant),
			]);
			for (const path of removedPaths) noteRevisions.set(path, ++revision);
			tasks = tasks.filter((task) => !removedPaths.has(task.note_path));
			if (event.path.endsWith('.md') && removedPaths.size === 1) return;
		} else if (event.note) {
			void loadNote(event.note.path);
			return;
		}
		// Directory/unknown events need the full scan; ordinary note saves do not.
		fullLoad += 1;
		debouncedLoad();
	}

	onMount(() => {
		void load();
		let dayTimer: ReturnType<typeof setTimeout> | undefined;
		const refreshDay = () => {
			const now = new Date();
			today = formatLocalDate(now);
			clearTimeout(dayTimer);
			const nextDay = new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1);
			dayTimer = setTimeout(refreshDay, nextDay.getTime() - now.getTime() + 1);
		};
		const resumeDay = () => {
			if (document.visibilityState === 'visible') { refreshDay(); nowTime = formatLocalTime(new Date()); }
		};
		refreshDay();
		// Due times make "overdue" change during the day.
		const minuteTimer = setInterval(() => { nowTime = formatLocalTime(new Date()); }, 30_000);
		document.addEventListener('visibilitychange', resumeDay);
		listen<FileEvent>('file-changed', ({ payload }) => handleFileChange(payload)).then((u) => {
			if (disposed) u();
			else unlisten = u;
		});
		return () => {
			disposed = true;
			fullLoad += 1;
			unlisten?.();
			clearTimeout(dayTimer);
			clearInterval(minuteTimer);
			document.removeEventListener('visibilitychange', resumeDay);
		};
	});

	let today = $state(formatLocalDate(new Date()));
	let nowTime = $state(formatLocalTime(new Date()));
	let dueFilter = $state<TaskDueFilter>('all');
	let tagFilter = $state('');
	const allTags = $derived(collectTaskTags(tasks));
	$effect(() => { if (tagFilter && !allTags.some(tag => tag.toLowerCase() === tagFilter.toLowerCase())) tagFilter = ''; });

	const prioRank: Record<string, number> = { high: 0, med: 1, low: 2 };
	function prank(p: string | null) { return p ? (prioRank[p] ?? 3) : 3; }
	// Free-text task filter: matches the task text or its note title (case-insensitive).
	const normalizedTaskQuery = $derived(taskQuery.trim().toLowerCase());
	function matchesQuery(t: TaskItem): boolean {
		if (!normalizedTaskQuery) return true;
		return t.text.toLowerCase().includes(normalizedTaskQuery) || t.note_title.toLowerCase().includes(normalizedTaskQuery);
	}

	const matchingTasks = $derived(tasks.filter((t) =>
		(!$tasksHideCompleted || !t.completed)
		&& (!$tasksOnlyFlagged || !!t.due || !!t.priority)
		&& matchesQuery(t)
		&& matchesTaskDueFilter(t.due, dueFilter, today, t.completed)
		&& matchesTaskTag(t.tags, tagFilter)
	));

	const filtered = $derived.by(() => {
		const list = matchingTasks.slice();
		list.sort((a, b) => {
			if (a.completed !== b.completed) return a.completed ? 1 : -1; // done last
			if ($tasksSort === 'priority') {
				const d = prank(a.priority) - prank(b.priority);
				if (d) return d;
			} else if ($tasksSort === 'note') {
				const d = a.note_title.localeCompare(b.note_title);
				if (d) return d;
			} else {
				const ad = taskDueKey(a.due, a.due_time ?? null);
				const bd = taskDueKey(b.due, b.due_time ?? null);
				if (ad !== bd) return ad < bd ? -1 : 1;
			}
			return a.text.localeCompare(b.text);
		});
		return list;
	});

	const openCount = $derived(tasks.filter((t) => !t.completed).length);

	function dueClass(t: TaskItem): string {
		if (!t.due || t.completed) return '';
		if (isTaskOverdue(t.due, t.due_time ?? null, t.completed, today, nowTime)) return 'overdue';
		if (t.due === today) return 'duetoday';
		return '';
	}

	function dueLabel(t: TaskItem): string {
		return t.due ? (t.due_time ? `${t.due} ${t.due_time}` : t.due) : 'due';
	}

	function remindLabel(t: TaskItem): string {
		if (!t.remind) return '';
		const [date, time] = t.remind.split('T');
		return date === t.due || date === today ? time : `${date} ${time}`;
	}

	async function toggle(t: TaskItem) {
		await onToggleTask(t);
		await loadNote(t.note_path);
	}

	let prioMenuFor = $state<string | null>(null);
	let dueMenuFor = $state<string | null>(null);
	let remindMenuFor = $state<string | null>(null);
	let dueDraft = $state({ date: '', time: '' });
	let remindDraft = $state({ date: '', time: '' });
	let repeatMenuFor = $state<string | null>(null);
	const repeatLabels = $derived(repeatLabelsFrom($ui));

	function openRepeatMenu(t: TaskItem) {
		prioMenuFor = null; dueMenuFor = null; remindMenuFor = null;
		repeatMenuFor = repeatMenuFor === rowKey(t) ? null : rowKey(t);
	}

	async function chooseRepeat(t: TaskItem, r: string | null) {
		repeatMenuFor = null;
		await onSetTaskRepeat(t, r);
		await loadNote(t.note_path);
	}

	function openDueMenu(t: TaskItem) {
		prioMenuFor = null; remindMenuFor = null; repeatMenuFor = null;
		dueDraft = { date: t.due ?? '', time: t.due_time ?? '' };
		dueMenuFor = dueMenuFor === rowKey(t) ? null : rowKey(t);
	}

	function openRemindMenu(t: TaskItem) {
		prioMenuFor = null; dueMenuFor = null; repeatMenuFor = null;
		// Default: the due time if there is one, else 09:00 on the due date or today.
		const remind = t.remind ?? `${t.due ?? today}T${t.due_time ?? '09:00'}`;
		remindDraft = { date: remind.slice(0, 10), time: remind.slice(11, 16) };
		remindMenuFor = remindMenuFor === rowKey(t) ? null : rowKey(t);
	}

	async function chooseRemind(t: TaskItem, r: string | null) {
		remindMenuFor = null;
		await onSetTaskRemind(t, r);
		await loadNote(t.note_path);
	}
	const rowKey = (t: TaskItem) => t.note_path + ':' + t.line + ':' + t.raw_line;

	async function choosePriority(t: TaskItem, p: string | null) {
		prioMenuFor = null;
		await onSetTaskPriority(t, p);
		await loadNote(t.note_path);
	}

	async function chooseDue(t: TaskItem, d: string | null) {
		dueMenuFor = null;
		await onSetTaskDue(t, d);
		await loadNote(t.note_path);
	}

	// ── Calendar ──
	// Layout persists per-vault (tasksLayout store -> VaultState). Android has no calendar.
	const viewLayout = $derived(isAndroid && $tasksLayout === 'calendar' ? 'list' : $tasksLayout);
	const calNow = new Date();
	let calMonth = $state(calNow.getMonth());
	let calYear = $state(calNow.getFullYear());
	let selectedDate = $state(formatLocalDate(calNow));

	const calMonthNames = $derived(Array.from({ length: 12 }, (_, month) => new Intl.DateTimeFormat($locale, { month: 'long' }).format(new Date(2024, month, 1))));
	// 0 = Sunday, 1 = Monday (default). Day names + grid offset follow the setting.
	const weekStartsOn = $derived($appConfig?.week_start === 'sunday' ? 0 : 1);
	const DOW = $derived(Array.from({ length: 7 }, (_, day) => new Intl.DateTimeFormat($locale, { weekday: 'short' }).format(new Date(2024, 0, 7 + day))));
	const calDayNames = $derived([...DOW.slice(weekStartsOn), ...DOW.slice(0, weekStartsOn)]);

	const tasksByDate = $derived.by(() => {
		const m = new Map<string, TaskItem[]>();
		for (const t of matchingTasks) {
			if (!t.due) continue;
			const arr = m.get(t.due);
			if (arr) arr.push(t);
			else m.set(t.due, [t]);
		}
		return m;
	});

	const undatedTasks = $derived(matchingTasks.filter((t) => !t.due));

	function byPriority(a: TaskItem, b: TaskItem) {
		if (a.completed !== b.completed) return a.completed ? 1 : -1;
		const d = prank(a.priority) - prank(b.priority);
		return d || a.text.localeCompare(b.text);
	}

	const selectedDayTasks = $derived(
		(selectedDate ? (tasksByDate.get(selectedDate) ?? []) : []).slice().sort(byPriority)
	);

	function calDays() {
		const firstWeekday = (new Date(calYear, calMonth, 1).getDay() - weekStartsOn + 7) % 7;
		const lastDate = new Date(calYear, calMonth + 1, 0).getDate();
		const cells: { day: number; date: string; current: boolean }[] = [];
		for (let i = 0; i < firstWeekday; i++) cells.push({ day: 0, date: '', current: false });
		for (let d = 1; d <= lastDate; d++) {
			const date = `${calYear}-${String(calMonth + 1).padStart(2, '0')}-${String(d).padStart(2, '0')}`;
			cells.push({ day: d, date, current: date === today });
		}
		return cells;
	}

	function calPrev() {
		if (calMonth === 0) { calMonth = 11; calYear -= 1; } else calMonth -= 1;
	}
	function calNext() {
		if (calMonth === 11) { calMonth = 0; calYear += 1; } else calMonth += 1;
	}
	function calToday() {
		const n = new Date();
		calMonth = n.getMonth();
		calYear = n.getFullYear();
		selectedDate = today;
	}

	function agendaTitle(date: string): string {
		if (date === today) return $ui("ui.today");
		const [y, mo, d] = date.split('-').map(Number);
		return new Date(y, mo - 1, d).toLocaleDateString($locale, { weekday: 'short', month: 'short', day: 'numeric' });
	}

	// ── Agenda ──
	// Tasks grouped by day: overdue ones under today, then each later day, then the undated.
	const agenda = $derived(buildAgenda(matchingTasks, today, nowTime));
	const agendaTodo = $derived(agenda.today.filter((t) => !t.completed).length);
	const agendaUnplanned = $derived(agenda.unplanned.filter((t) => !t.completed).length);
	const relativeDays = $derived(new Intl.RelativeTimeFormat($locale, { numeric: 'auto' }));
	// A counter narrows the agenda to its group; pressing it again shows everything.
	type AgendaFocus = 'todo' | 'overdue' | 'unplanned';
	let agendaFocus = $state<AgendaFocus | null>(null);
	const toggleAgendaFocus = (focus: AgendaFocus) => { agendaFocus = agendaFocus === focus ? null : focus; };
	const agendaTodayRows = $derived([
		...(agendaFocus === null || agendaFocus === 'overdue' ? agenda.overdue : []),
		...(agendaFocus === null || agendaFocus === 'todo' ? agenda.today : []),
	]);

	function agendaDayTitle(date: string): string {
		const [y, mo, d] = date.split('-').map(Number);
		const sameYear = date.slice(0, 4) === today.slice(0, 4);
		return new Date(y, mo - 1, d).toLocaleDateString($locale, { weekday: 'long', day: 'numeric', month: 'long', ...(sameYear ? {} : { year: 'numeric' }) });
	}

	function relativeDue(t: TaskItem): string {
		return t.due ? relativeDays.format(daysBetween(today, t.due), 'day') : $ui("ui.set_due_date");
	}

	// ── Quick add ──
	// One line typed in the agenda becomes a task in the vault's inbox note. Phrases such as
	// "due in 2 days" or "remind tomorrow 9:30" are turned into due:/remind:/repeat: tokens.
	const DEFAULT_INBOX = 'Inbox.md';
	let quickText = $state('');
	let quickBusy = $state(false);
	let quickError = $state<string | null>(null);
	let inboxMenuOpen = $state(false);
	let inboxDraft = $state('');
	const inboxNote = $derived(activeVaultConfig($appConfig)?.tasks_inbox || DEFAULT_INBOX);
	const inboxLabel = $derived(inboxNote.replace(/\.md$/i, ''));
	const quickTask = $derived(parseQuickTask(quickText, new Date(`${today}T${nowTime}`)));
	const quickChanged = $derived(!!quickTask.line && quickTask.line !== quickText.trim().replace(/\s+/g, ' '));

	// Notes that already hold tasks, as vault-relative paths, to pick the inbox from.
	const inboxSuggestions = $derived.by(() => {
		const vault = $appConfig?.active_vault ?? '';
		const notes = new Set<string>();
		for (const t of tasks) {
			if (vault && t.note_path.startsWith(vault)) notes.add(t.note_path.slice(vault.length).replace(/\\/g, '/').replace(/^\/+/, ''));
		}
		return [...notes].sort((a, b) => a.localeCompare(b));
	});

	async function addQuickTask() {
		const line = quickTask.line;
		if (!line || quickBusy) return;
		quickBusy = true;
		quickError = null;
		try {
			const path = await onAddTask(line);
			quickText = '';
			if (path) await loadNote(path);
		} catch (error) {
			quickError = $ui("tasks.quickAdd.failed", { error: error instanceof Error ? error.message : String(error) });
		} finally {
			quickBusy = false;
		}
	}

	function openInboxMenu() {
		inboxDraft = inboxLabel;
		quickError = null;
		inboxMenuOpen = !inboxMenuOpen;
	}

	async function saveInbox(note: string | null) {
		const active = activeVaultConfig($appConfig);
		if (!active) return;
		try {
			const stored = await setTasksInbox(note?.trim() || null);
			const current = $appConfig;
			const target = activeVaultConfig(current);
			if (current && target) {
				$appConfig = { ...current, vaults: current.vaults.map((v) => v === target ? { ...v, tasks_inbox: stored } : v) };
			}
			inboxMenuOpen = false;
		} catch (error) {
			quickError = String(error);
		}
	}

	// Drag a task (from the agenda or "No due date") onto a day to (re)schedule it.
	let draggedTask = $state<TaskItem | null>(null);
	let dragOverDate = $state<string | null>(null);

	async function dropOnDay(date: string) {
		const t = draggedTask;
		draggedTask = null;
		dragOverDate = null;
		if (!t || t.due === date) return;
		// Moving to another day keeps the task's time.
		await onSetTaskDue(t, composeDue(date, t.due_time ?? ''));
		await loadNote(t.note_path);
	}
</script>

<div class="tasks-view" class:mobile={isMobile}>
	{#if prioMenuFor || dueMenuFor || remindMenuFor || repeatMenuFor}
		<!-- svelte-ignore a11y_consider_explicit_label -->
		<button class="prio-backdrop" onclick={() => { prioMenuFor = null; dueMenuFor = null; remindMenuFor = null; repeatMenuFor = null; }} aria-label={$ui("ui.close_menu")}></button>
	{/if}
	<div class="tasks-controls">
		<input class="tasks-filter" type="text" placeholder={$ui("ui.filter_tasks")} bind:value={taskQuery} onkeydown={(e) => { if (e.key === 'Escape') taskQuery = ''; }} aria-label={$ui("ui.filter_tasks_by_text")} />
		<button class="tasks-ctl" class:active={dueFilter === 'today'} aria-pressed={dueFilter === 'today'} onclick={() => { dueFilter = dueFilter === 'today' ? 'all' : 'today'; if (dueFilter === 'today') calToday(); }} title={$ui("ui.show_tasks_due_today")}>{$ui("ui.today")}</button>
		<button class="tasks-ctl" class:active={dueFilter === 'overdue'} aria-pressed={dueFilter === 'overdue'} onclick={() => { dueFilter = dueFilter === 'overdue' ? 'all' : 'overdue'; }} title={$ui("ui.show_tasks_due_before_today")}>{$ui("ui.overdue")}</button>
		<button class="tasks-ctl" class:active={$tasksHideCompleted} onclick={() => ($tasksHideCompleted = !$tasksHideCompleted)} title={$ui("ui.hide_completed_tasks")}>{$ui("ui.hide_done")}</button>
		<button class="tasks-ctl" class:active={$tasksOnlyFlagged} onclick={() => ($tasksOnlyFlagged = !$tasksOnlyFlagged)} title={$ui("ui.only_show_tasks_with_a_due_date_or_priority")}>{$ui("ui.flagged")}</button>
		{#if allTags.length}
			<select class="tasks-ctl tasks-tag-filter" class:active={!!tagFilter} bind:value={tagFilter} aria-label={$ui("tasks.tagFilter")} title={$ui("tasks.tagFilter")}>
				<option value="">{$ui("tasks.allTags")}</option>
				{#each allTags as tag (tag)}<option value={tag}>#{tag}</option>{/each}
			</select>
		{/if}
		<div class="tasks-layout">
			<button class="tasks-ctl" class:active={viewLayout === 'list'} onclick={() => ($tasksLayout = 'list')} title={$ui("ui.list_view")}>{$ui("ui.list")}</button>
			<button class="tasks-ctl" class:active={viewLayout === 'agenda'} onclick={() => ($tasksLayout = 'agenda')} title={$ui("tasks.agendaView")}>{$ui("tasks.agenda")}</button>
			{#if !isAndroid}
				<button class="tasks-ctl" class:active={viewLayout === 'calendar'} onclick={() => ($tasksLayout = 'calendar')} title={$ui("ui.calendar_view")}>{$ui("ui.calendar")}</button>
			{/if}
		</div>
		{#if viewLayout === 'list'}
			<div class="tasks-sort">
				{#each [['due', 'Due'], ['priority', 'Priority'], ['note', 'Note']] as [v, label]}
					<button class="tasks-ctl" class:active={$tasksSort === v} onclick={() => ($tasksSort = v as 'due' | 'priority' | 'note')}>{$ui(v === 'due' ? 'tasks.sort.due' : v === 'priority' ? 'tasks.sort.priority' : 'tasks.sort.note')}</button>
				{/each}
			</div>
		{/if}
	</div>

	{#snippet dueMenu(t: TaskItem)}
		{#if dueMenuFor === rowKey(t)}
			<!-- svelte-ignore a11y_click_events_have_key_events -->
			<!-- svelte-ignore a11y_no_static_element_interactions -->
			<div use:keepInView class="due-menu" onclick={(e) => e.stopPropagation()}>
				<DateSelect class="due-input-time" autofocus label={$ui("ui.set_due_date")} bind:value={dueDraft.date} />
				<TimeSelect class="due-input-time" allowEmpty label={$ui("tasks.dueTime")} title={$ui("tasks.dueTimeHint")} bind:value={dueDraft.time} />
				<div class="due-actions">
					<button class="prio-opt" disabled={!dueDraft.date} onclick={() => chooseDue(t, composeDue(dueDraft.date, dueDraft.time))}>{$ui("tasks.save")}</button>
					{#if t.due}<button class="prio-opt prio-clear" onclick={() => chooseDue(t, null)}>{$ui("ui.clear")}</button>{/if}
				</div>
			</div>
		{/if}
	{/snippet}

	{#snippet agendaRow(t: TaskItem)}
		{@const late = dueClass(t) === 'overdue'}
		<div class="ag-row" class:done={t.completed} class:late>
			<div class="ag-rail">
				<button class="ag-check" class:checked={t.completed} onclick={() => toggle(t)} title={t.completed ? $ui("ui.mark_not_done") : $ui("ui.mark_done")} aria-label={$ui("ui.toggle_done")}>{#if late}!{/if}</button>
				<span class="ag-line" aria-hidden="true"></span>
			</div>
			<!-- svelte-ignore a11y_no_static_element_interactions -->
			<!-- svelte-ignore a11y_click_events_have_key_events -->
			<div class="ag-main" onclick={() => onOpenTask(t)}>
				<div class="ag-text">{t.due_time ? `${t.due_time} ` : ''}{t.text}</div>
				<div class="ag-meta">
					<span class="task-due-wrap">
						<button class="ag-chip ag-due" title={t.due ? dueLabel(t) : $ui("ui.set_due_date")} aria-label={$ui("ui.set_due_date")} onclick={(e) => { e.stopPropagation(); openDueMenu(t); }}>
							<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="3" y="4" width="18" height="18" rx="2"/><line x1="16" y1="2" x2="16" y2="6"/><line x1="8" y1="2" x2="8" y2="6"/><line x1="3" y1="10" x2="21" y2="10"/></svg>
							<span>{relativeDue(t)}</span>
						</button>
						{@render dueMenu(t)}
					</span>
					<span class="ag-chip ag-note">
						<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>
						<span>{t.note_title}</span>
					</span>
					{#if t.priority}<span class="ag-chip ag-prio prio-text-{t.priority}">{t.priority === 'high' ? $ui("ui.high") : t.priority === 'med' ? $ui("ui.med") : $ui("ui.low")}</span>{/if}
					{#if t.repeat}<span class="ag-chip" title={$ui("tasks.repeatTitle", { rule: repeatLabel(t.repeat, repeatLabels) })}>↻ {repeatLabel(t.repeat, repeatLabels)}</span>{/if}
					{#if t.remind}<span class="ag-chip" title={$ui("tasks.reminderAt", { time: t.remind.replace('T', ' ') })}>
						<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.73 21a2 2 0 0 1-3.46 0"/></svg>
						<span>{remindLabel(t)}</span>
					</span>{/if}
					{#each t.tags ?? [] as tag (tag)}<span class="ag-chip">#{tag}</span>{/each}
				</div>
			</div>
		</div>
	{/snippet}

	{#snippet taskRow(t: TaskItem, dragMode: boolean)}
		<!-- svelte-ignore a11y_no_static_element_interactions -->
		<div
			class="task-row"
			class:done={t.completed}
			class:draggable={dragMode}
			draggable={dragMode}
			ondragstart={(e) => { if (!dragMode) return; draggedTask = t; if (e.dataTransfer) { e.dataTransfer.effectAllowed = 'move'; e.dataTransfer.setData('text/plain', rowKey(t)); } }}
			ondragend={() => { draggedTask = null; dragOverDate = null; }}
		>
			<button class="task-check" class:checked={t.completed} onclick={(e) => { e.stopPropagation(); toggle(t); }} title={t.completed ? $ui("ui.mark_not_done") : $ui("ui.mark_done")} aria-label={$ui("ui.toggle_done")}></button>
			<!-- svelte-ignore a11y_no_static_element_interactions -->
			<!-- svelte-ignore a11y_click_events_have_key_events -->
			<div class="task-main" onclick={() => onOpenTask(t)}>
				<div class="task-line">
					<span class="task-prio-wrap">
						<button
							class="task-prio prio-{t.priority ?? 'none'}"
							class:set={!!t.priority}
							title={$ui("ui.set_priority")}
							aria-label={$ui("ui.set_priority")}
							onclick={(e) => { e.stopPropagation(); dueMenuFor = null; remindMenuFor = null; repeatMenuFor = null; prioMenuFor = prioMenuFor === rowKey(t) ? null : rowKey(t); }}
						>{t.priority ?? '!'}</button>
						{#if prioMenuFor === rowKey(t)}
							<div use:keepInView class="prio-menu" role="menu">
								<button class="prio-opt prio-high" onclick={(e) => { e.stopPropagation(); choosePriority(t, 'high'); }}>{$ui("ui.high")}</button>
								<button class="prio-opt prio-med" onclick={(e) => { e.stopPropagation(); choosePriority(t, 'med'); }}>{$ui("ui.med")}</button>
								<button class="prio-opt prio-low" onclick={(e) => { e.stopPropagation(); choosePriority(t, 'low'); }}>{$ui("ui.low")}</button>
								<button class="prio-opt prio-clear" onclick={(e) => { e.stopPropagation(); choosePriority(t, null); }}>{$ui("ui.none")}</button>
							</div>
						{/if}
					</span>
					<span class="task-label">{t.text}</span>
					<span class="task-due-wrap">
						<button
							class="task-due {dueClass(t)}"
							class:set={!!t.due}
							title={$ui("ui.set_due_date")}
							aria-label={$ui("ui.set_due_date")}
							onclick={(e) => { e.stopPropagation(); openDueMenu(t); }}
						>{dueLabel(t)}</button>
						{@render dueMenu(t)}
					</span>
					<span class="task-due-wrap">
						<button
							class="task-remind"
							class:set={!!t.remind}
							title={t.remind ? $ui("tasks.reminderAt", { time: t.remind.replace('T', ' ') }) : $ui("tasks.setReminder")}
							aria-label={$ui("tasks.setReminder")}
							onclick={(e) => { e.stopPropagation(); openRemindMenu(t); }}
						>
							<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M18 8A6 6 0 0 0 6 8c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.73 21a2 2 0 0 1-3.46 0"/></svg>
							{#if t.remind}<span>{remindLabel(t)}</span>{/if}
						</button>
						{#if remindMenuFor === rowKey(t)}
							<!-- svelte-ignore a11y_click_events_have_key_events -->
							<!-- svelte-ignore a11y_no_static_element_interactions -->
							<div use:keepInView class="due-menu remind-menu" onclick={(e) => e.stopPropagation()}>
								<DateSelect class="due-input-time" autofocus label={$ui("tasks.setReminder")} bind:value={remindDraft.date} />
								<TimeSelect class="due-input-time" label={$ui("tasks.setReminder")} bind:value={remindDraft.time} />
								<div class="due-actions">
									<button class="prio-opt" disabled={!remindDraft.date || !remindDraft.time} onclick={() => chooseRemind(t, `${remindDraft.date}T${remindDraft.time}`)}>{$ui("tasks.save")}</button>
									{#if t.remind}<button class="prio-opt prio-clear" onclick={() => chooseRemind(t, null)}>{$ui("ui.clear")}</button>{/if}
								</div>
							</div>
						{/if}
					</span>
					<span class="task-due-wrap">
						<button
							class="task-remind task-repeat"
							class:set={!!t.repeat}
							title={t.repeat ? $ui("tasks.repeatTitle", { rule: repeatLabel(t.repeat, repeatLabels) }) : $ui("tasks.repeat")}
							aria-label={$ui("tasks.repeat")}
							onclick={(e) => { e.stopPropagation(); openRepeatMenu(t); }}
						>
							<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><polyline points="17 1 21 5 17 9"/><path d="M3 11V9a4 4 0 0 1 4-4h14"/><polyline points="7 23 3 19 7 15"/><path d="M21 13v2a4 4 0 0 1-4 4H3"/></svg>
							{#if t.repeat}<span>{repeatLabel(t.repeat, repeatLabels)}</span>{/if}
						</button>
						{#if repeatMenuFor === rowKey(t)}
							<!-- svelte-ignore a11y_click_events_have_key_events -->
							<!-- svelte-ignore a11y_no_static_element_interactions -->
							<div use:keepInView class="prio-menu repeat-menu" role="menu" tabindex="-1" onclick={(e) => e.stopPropagation()}>
								{#each REPEAT_PRESETS as preset}
									<button class="prio-opt" class:active={t.repeat === preset} onclick={() => chooseRepeat(t, preset)}>{repeatLabel(preset, repeatLabels)}</button>
								{/each}
								{#if t.repeat}<button class="prio-opt prio-clear" onclick={() => chooseRepeat(t, null)}>{$ui("tasks.repeatNone")}</button>{/if}
							</div>
						{/if}
					</span>
				</div>
				<div class="task-note">{t.note_title}</div>
			</div>
		</div>
	{/snippet}

	{#if loading}
		<div class="tasks-empty">{$ui("ui.loading")}</div>
	{:else if viewLayout === 'calendar'}
		<div class="tasks-cal-pane">
			<div class="cal">
				<div class="cal-nav">
					<button class="cal-nav-btn" onclick={calPrev} title={$ui("ui.previous_month")} aria-label={$ui("ui.previous_month")}>
						<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"/></svg>
					</button>
					<button class="cal-title" onclick={calToday} title={$ui("ui.jump_to_today")}>{$uiLabel(calMonthNames[calMonth])} {calYear}</button>
					<button class="cal-nav-btn" onclick={calNext} title={$ui("ui.next_month")} aria-label={$ui("ui.next_month")}>
						<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 18 15 12 9 6"/></svg>
					</button>
				</div>
				<div class="cal-grid">
					{#each calDayNames as name}<div class="cal-head">{name}</div>{/each}
					{#each calDays() as cell}
						{#if cell.day === 0}
							<div class="cal-cell empty"></div>
						{:else}
							{@const cnt = (tasksByDate.get(cell.date) ?? []).length}
							<button
								class="cal-cell"
								class:today={cell.current}
								class:active={cell.date === selectedDate}
								class:has-tasks={cnt > 0}
								class:drop-over={dragOverDate === cell.date}
								onclick={() => (selectedDate = cell.date)}
								ondragover={(e) => { if (draggedTask) { e.preventDefault(); dragOverDate = cell.date; } }}
								ondragleave={() => { if (dragOverDate === cell.date) dragOverDate = null; }}
								ondrop={(e) => { e.preventDefault(); dropOnDay(cell.date); }}
							>
								<span class="cal-day">{cell.day}</span>
								{#if cnt > 0}<span class="cal-count" class:overdue={cell.date < today}>{cnt}</span>{/if}
							</button>
						{/if}
					{/each}
				</div>
			</div>
			<div class="cal-agenda">
				<div class="agenda-section">
					<div class="agenda-head" class:overdue={selectedDate < today}>{agendaTitle(selectedDate)}</div>
					{#if selectedDayTasks.length === 0}
						<div class="tasks-empty-sm">{$ui("ui.nothing_due")}</div>
					{:else}
						{#each selectedDayTasks as t (rowKey(t))}{@render taskRow(t, true)}{/each}
					{/if}
				</div>
				{#if undatedTasks.length}
					<div class="agenda-section">
						<div class="agenda-head">{$ui("ui.no_due_date", { value0: undatedTasks.length })}</div>
						{#each undatedTasks as t (rowKey(t))}{@render taskRow(t, true)}{/each}
					</div>
				{/if}
			</div>
		</div>
	{:else if viewLayout === 'agenda'}
		<div class="agenda-pane">
			<section class="ag-day ag-today" data-agenda="today">
				<h3 class="ag-date">{agendaDayTitle(today)}</h3>
				<div class="ag-title">{$ui("ui.today")}</div>
				<div class="ag-stats">
					<button class="ag-stat" class:active={agendaFocus === 'todo'} aria-pressed={agendaFocus === 'todo'} onclick={() => toggleAgendaFocus('todo')}>
						<span class="ag-stat-num">{agendaTodo}</span>
						<span class="ag-stat-label">{$ui("tasks.agenda.todo")}</span>
					</button>
					<button class="ag-stat" class:alert={agenda.overdue.length > 0} class:active={agendaFocus === 'overdue'} aria-pressed={agendaFocus === 'overdue'} onclick={() => toggleAgendaFocus('overdue')}>
						<span class="ag-stat-num">{agenda.overdue.length}</span>
						<span class="ag-stat-label">{$ui("ui.overdue")}</span>
					</button>
					<button class="ag-stat" class:active={agendaFocus === 'unplanned'} aria-pressed={agendaFocus === 'unplanned'} onclick={() => toggleAgendaFocus('unplanned')}>
						<span class="ag-stat-num">{agendaUnplanned}</span>
						<span class="ag-stat-label">{$ui("tasks.agenda.unplanned")}</span>
					</button>
				</div>
				<form class="ag-add" onsubmit={(e) => { e.preventDefault(); void addQuickTask(); }}>
					<div class="ag-add-head">
						<button type="button" class="ag-add-inbox" title={$ui("tasks.quickAdd.inbox")} aria-label={$ui("tasks.quickAdd.inbox")} aria-expanded={inboxMenuOpen} onclick={openInboxMenu}>
							<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>
							<span>{inboxLabel}</span>
						</button>
					</div>
					{#if inboxMenuOpen}
						<div class="ag-inbox-menu">
							<input class="ag-inbox-input" type="text" list="ag-inbox-notes" aria-label={$ui("tasks.quickAdd.inbox")} placeholder="Inbox" bind:value={inboxDraft} spellcheck="false" autocomplete="off" onkeydown={(e) => { if (e.key === 'Enter') { e.preventDefault(); void saveInbox(inboxDraft); } else if (e.key === 'Escape') inboxMenuOpen = false; }} />
							<datalist id="ag-inbox-notes">
								{#each inboxSuggestions as note (note)}<option value={note.replace(/\.md$/i, '')}></option>{/each}
							</datalist>
							<p class="ag-inbox-hint">{$ui("tasks.quickAdd.inboxHint")}</p>
							<div class="due-actions">
								<button type="button" class="prio-opt" disabled={!inboxDraft.trim()} onclick={() => saveInbox(inboxDraft)}>{$ui("tasks.save")}</button>
								<button type="button" class="prio-opt prio-clear" onclick={() => saveInbox(null)}>{$ui("tasks.quickAdd.useDefault")}</button>
							</div>
						</div>
					{/if}
					<div class="ag-add-row">
						<input class="ag-add-input" type="text" enterkeyhint="done" autocomplete="off" aria-label={$ui("tasks.quickAdd.add")} placeholder={$ui("tasks.quickAdd.placeholder")} bind:value={quickText} disabled={quickBusy} />
						<button type="submit" class="ag-add-btn" disabled={!quickTask.line || quickBusy} title={$ui("tasks.quickAdd.add")} aria-label={$ui("tasks.quickAdd.add")}>
							<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" aria-hidden="true"><line x1="12" y1="5" x2="12" y2="19"/><line x1="5" y1="12" x2="19" y2="12"/></svg>
						</button>
					</div>
					{#if quickChanged}<div class="ag-add-preview" aria-live="polite">{quickTask.line}</div>{/if}
					{#if quickError}<div class="ag-add-error" role="alert">{quickError}</div>{/if}
				</form>
				{#if agendaFocus !== 'unplanned'}
					{#if agendaTodayRows.length === 0}
						<div class="tasks-empty-sm">{$ui("ui.nothing_due")}</div>
					{:else}
						{#each agendaTodayRows as t (rowKey(t))}{@render agendaRow(t)}{/each}
					{/if}
				{/if}
			</section>
			{#each agendaFocus === null ? agenda.upcoming : [] as day (day.date)}
				<section class="ag-day">
					<h3 class="ag-date">{agendaDayTitle(day.date)}</h3>
					{#each day.tasks as t (rowKey(t))}{@render agendaRow(t)}{/each}
				</section>
			{/each}
			{#if agenda.unplanned.length && (agendaFocus === null || agendaFocus === 'unplanned')}
				<section class="ag-day" data-agenda="unplanned">
					<h3 class="ag-date">{$ui("ui.no_due_date", { value0: agenda.unplanned.length })}</h3>
					{#each agenda.unplanned as t (rowKey(t))}{@render agendaRow(t)}{/each}
				</section>
			{/if}
		</div>
	{:else if filtered.length === 0}
		<div class="tasks-empty">
			{#if tasks.length === 0}
				{$ui("ui.no_tasks_add")} <code>- [ ] {$ui('tasks.example')}</code> {$ui("ui.to_any_note")}
			{:else if $tasksHideCompleted && openCount === 0}
				{$ui("ui.all_tasks_are_complete")}
			{:else}
				{$ui("ui.no_tasks_match_these_filters")}
			{/if}
		</div>
	{:else}
		<div class="tasks-list">
			{#each filtered as t (rowKey(t))}{@render taskRow(t, false)}{/each}
		</div>
	{/if}
</div>

<style>
	.tasks-view {
		display: flex;
		flex-direction: column;
		height: 100%;
		overflow: hidden;
	}
	.tasks-controls {
		display: flex;
		align-items: center;
		gap: 6px;
		padding: 8px 10px;
		border-bottom: 1px solid var(--border-color);
		flex-wrap: wrap;
		flex-shrink: 0;
	}
	.tasks-sort {
		display: flex;
		gap: 2px;
		margin-left: auto;
	}
	.tasks-layout {
		display: flex;
		gap: 2px;
	}
	.tasks-ctl {
		padding: 3px 8px;
		border: 1px solid var(--border-color);
		border-radius: 5px;
		background: var(--bg-secondary);
		color: var(--text-secondary);
		font-size: 12px;
		cursor: pointer;
	}
	.tasks-ctl.active {
		background: var(--accent);
		color: #fff;
		border-color: var(--accent);
	}
	.tasks-filter {
		width: 150px;
		padding: 3px 8px;
		border: 1px solid var(--border-color);
		border-radius: 5px;
		background: var(--bg-secondary);
		color: var(--text-primary);
		font-size: 12px;
	}
	.tasks-view.mobile .tasks-filter {
		flex-basis: 100%;
		min-height: 44px;
	}
	.tasks-view.mobile .tasks-ctl {
		min-width: 44px;
		min-height: 44px;
	}
	/* Marking a task done is the main action on a phone: widen the tap area without changing how the box looks,
	   staying clear of the priority control that follows it. */
	.tasks-view.mobile .task-check::before {
		content: '';
		position: absolute;
		inset: -16px -6px -16px -16px;
	}
	.tasks-filter::placeholder { color: var(--text-tertiary); }
	.tasks-filter:focus { outline: none; border-color: var(--accent); }
	.tasks-list {
		flex: 1;
		overflow-y: auto;
		padding: 4px 0;
	}
	.tasks-empty {
		padding: 24px 16px;
		color: var(--text-tertiary);
		font-size: 13px;
		text-align: center;
	}
	.task-row {
		display: flex;
		align-items: flex-start;
		gap: 8px;
		padding: 7px 12px;
		border-bottom: 1px solid var(--border-color);
	}
	.task-row:hover {
		background: var(--bg-hover);
	}
	.task-row.draggable { cursor: grab; }
	.task-row.draggable:active { cursor: grabbing; }
	.task-check {
		width: 16px;
		height: 16px;
		margin-top: 2px;
		border: 2px solid var(--border-color);
		border-radius: 4px;
		background: var(--bg-primary);
		cursor: pointer;
		flex-shrink: 0;
		position: relative;
	}
	.task-check:hover {
		border-color: var(--accent);
	}
	.task-check.checked {
		background: var(--accent);
		border-color: var(--accent);
	}
	.task-check.checked::after {
		content: '';
		position: absolute;
		left: 3px;
		top: 0;
		width: 5px;
		height: 9px;
		border: solid #fff;
		border-width: 0 2px 2px 0;
		transform: rotate(45deg);
	}
	.task-main {
		flex: 1;
		min-width: 0;
		cursor: pointer;
	}
	.task-line {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 5px;
		font-size: 13px;
		color: var(--text-primary);
	}
	.task-row.done .task-label {
		text-decoration: line-through;
		color: var(--text-tertiary);
	}
	.task-label {
		word-break: break-word;
	}
	.task-prio-wrap {
		position: relative;
		display: inline-flex;
		flex-shrink: 0;
	}
	.task-prio {
		font-size: 10px;
		font-weight: 600;
		text-transform: uppercase;
		padding: 1px 5px;
		border-radius: 4px;
		color: #fff;
		border: none;
		cursor: pointer;
		line-height: 1.5;
	}
	.task-prio.prio-none {
		background: transparent;
		color: var(--text-tertiary);
		border: 1px dashed var(--border-color);
		opacity: 0.4;
		transition: opacity 0.1s;
	}
	.task-row:hover .task-prio.prio-none { opacity: 1; }
	.prio-high { background: #ef4444; }
	.prio-med { background: #f59e0b; }
	.prio-low { background: #64748b; }
	.prio-menu {
		position: absolute;
		top: 100%;
		left: 0;
		margin-top: 3px;
		z-index: 51;
		display: flex;
		flex-direction: column;
		min-width: 84px;
		background: var(--bg-primary);
		border: 1px solid var(--border-color);
		border-radius: 6px;
		box-shadow: 0 4px 14px rgba(0, 0, 0, 0.18);
		overflow: hidden;
		padding: 3px;
		gap: 2px;
	}
	.prio-opt {
		text-align: left;
		padding: 4px 8px;
		font-size: 12px;
		border: none;
		border-radius: 4px;
		background: transparent;
		color: var(--text-primary);
		cursor: pointer;
	}
	.prio-opt:hover { background: var(--bg-hover); }
	.prio-opt.prio-high { color: #ef4444; background: transparent; }
	.prio-opt.prio-med { color: #f59e0b; background: transparent; }
	.prio-opt.prio-low { color: #64748b; background: transparent; }
	.prio-opt.prio-high:hover,
	.prio-opt.prio-med:hover,
	.prio-opt.prio-low:hover { background: var(--bg-hover); }
	.prio-opt.prio-clear { color: var(--text-tertiary); }
	.prio-backdrop {
		position: fixed;
		inset: 0;
		z-index: 50;
		background: transparent;
		border: none;
		padding: 0;
		cursor: default;
	}
	.task-due-wrap {
		position: relative;
		display: inline-flex;
		flex-shrink: 0;
	}
	.task-due {
		font-size: 11px;
		padding: 1px 6px;
		border-radius: 4px;
		background: var(--bg-secondary);
		color: var(--text-secondary);
		border: 1px solid var(--border-color);
		cursor: pointer;
		font-family: inherit;
		line-height: 1.5;
	}
	.task-due:not(.set) {
		background: transparent;
		border-style: dashed;
		color: var(--text-tertiary);
		opacity: 0.4;
		transition: opacity 0.1s;
	}
	.task-row:hover .task-due:not(.set) { opacity: 1; }
	.task-due.overdue {
		color: #ef4444;
		border-color: #ef4444;
	}
	.task-due.duetoday {
		color: #f59e0b;
		border-color: #f59e0b;
	}
	.due-menu {
		position: absolute;
		top: 100%;
		left: 0;
		margin-top: 3px;
		z-index: 51;
		display: flex;
		flex-direction: column;
		gap: 4px;
		background: var(--bg-primary);
		border: 1px solid var(--border-color);
		border-radius: 6px;
		box-shadow: 0 4px 14px rgba(0, 0, 0, 0.18);
		padding: 6px;
	}
	.due-menu :global(.due-input-time) { font-size: 12px; align-self: flex-start; }
	.task-remind {
		display: inline-flex;
		align-items: center;
		gap: 3px;
		font-size: 11px;
		padding: 1px 5px;
		border-radius: 4px;
		border: 1px solid transparent;
		background: transparent;
		color: var(--text-tertiary);
		cursor: pointer;
		font-family: inherit;
		line-height: 1.5;
		opacity: 0.6;
	}
	.task-row:hover .task-remind, .task-remind.set { opacity: 1; }
	.task-remind.set {
		color: var(--accent);
		border-color: var(--border-color);
		background: var(--bg-secondary);
	}
	.remind-menu { left: auto; right: 0; }
	.repeat-menu { left: auto; right: 0; min-width: 150px; white-space: nowrap; }
	.repeat-menu .prio-opt.active { font-weight: 600; color: var(--accent); }
	.due-actions { display: flex; gap: 4px; }
	.tasks-tag-filter { max-width: 140px; }
	.task-note {
		font-size: 11px;
		color: var(--text-tertiary);
		margin-top: 2px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	/* Calendar */
	.tasks-cal-pane {
		flex: 1;
		overflow-y: auto;
		display: flex;
		flex-direction: column;
	}
	.cal {
		padding: 10px 12px;
		border-bottom: 1px solid var(--border-color);
		flex-shrink: 0;
	}
	.cal-nav {
		display: flex;
		align-items: center;
		justify-content: space-between;
		margin-bottom: 8px;
	}
	.cal-nav-btn {
		display: flex;
		align-items: center;
		justify-content: center;
		width: 26px;
		height: 26px;
		border: none;
		border-radius: 5px;
		background: transparent;
		color: var(--text-secondary);
		cursor: pointer;
	}
	.cal-nav-btn:hover { background: var(--bg-hover); }
	.cal-title {
		border: none;
		background: transparent;
		color: var(--text-primary);
		font-size: 13px;
		font-weight: 600;
		cursor: pointer;
		padding: 3px 8px;
		border-radius: 5px;
	}
	.cal-title:hover { background: var(--bg-hover); }
	.cal-grid {
		display: grid;
		grid-template-columns: repeat(7, 1fr);
		gap: 2px;
	}
	.cal-head {
		text-align: center;
		font-size: 10px;
		font-weight: 600;
		color: var(--text-tertiary);
		padding: 2px 0;
	}
	.cal-cell {
		position: relative;
		aspect-ratio: 1;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: 1px;
		border: 1px solid transparent;
		border-radius: 6px;
		background: transparent;
		color: var(--text-primary);
		font-size: 12px;
		cursor: pointer;
	}
	.cal-cell.empty { cursor: default; }
	.cal-cell:not(.empty):hover { background: var(--bg-hover); }
	.cal-cell.today { border-color: var(--accent); color: var(--accent); font-weight: 700; }
	.cal-cell.active { background: var(--accent); color: #fff; }
	.cal-cell.drop-over {
		border: 1px dashed var(--accent);
		background: var(--bg-hover);
	}
	.cal-count {
		min-width: 15px;
		height: 15px;
		padding: 0 4px;
		border-radius: 8px;
		background: var(--accent);
		color: #fff;
		font-size: 9px;
		font-weight: 700;
		display: flex;
		align-items: center;
		justify-content: center;
		line-height: 1;
	}
	.cal-count.overdue { background: #ef4444; }
	.cal-cell.active .cal-count { background: rgba(255, 255, 255, 0.3); }
	.cal-agenda {
		flex: 1;
	}
	.agenda-section {
		border-bottom: 1px solid var(--border-color);
		padding-bottom: 4px;
	}
	.agenda-head {
		padding: 8px 12px 4px;
		font-size: 11px;
		font-weight: 700;
		text-transform: uppercase;
		letter-spacing: 0.03em;
		color: var(--text-tertiary);
	}
	.agenda-head.overdue { color: #ef4444; }
	.tasks-empty-sm {
		padding: 6px 12px 10px;
		font-size: 12px;
		color: var(--text-tertiary);
	}

	/* Agenda: one column that reads the same in a narrow pane, a wide window and on a phone. */
	.agenda-pane {
		flex: 1;
		overflow-y: auto;
		padding: 4px 14px 24px;
	}
	.ag-day {
		max-width: 720px;
		margin: 0 auto;
		padding: 14px 0 6px;
		scroll-margin-top: 4px;
	}
	.ag-day + .ag-day { border-top: 1px solid var(--border-color); }
	.ag-date {
		margin: 0 0 8px;
		font-size: 13px;
		font-weight: 700;
		color: var(--text-primary);
	}
	.ag-date::first-letter { text-transform: uppercase; }
	.ag-title {
		text-align: center;
		font-size: 20px;
		font-weight: 700;
		color: var(--text-primary);
		margin: 6px 0 12px;
	}
	.ag-stats {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: 8px;
		max-width: 480px;
		margin: 0 auto 14px;
	}
	.ag-stat {
		display: flex;
		flex-direction: column;
		align-items: center;
		gap: 2px;
		min-width: 0;
		padding: 8px 4px;
		border: 1px solid var(--border-color);
		border-radius: 8px;
		background: var(--bg-secondary);
		color: var(--text-primary);
		font-family: inherit;
		cursor: pointer;
	}
	.ag-stat:hover { background: var(--bg-hover); }
	.ag-stat.active { border-color: var(--accent); box-shadow: inset 0 0 0 1px var(--accent); }
	.ag-stat-num { font-size: 16px; font-weight: 600; line-height: 1.2; }
	.ag-stat-label {
		max-width: 100%;
		font-size: 11px;
		color: var(--text-secondary);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.ag-stat.alert .ag-stat-num { color: #ef4444; }
	.ag-add {
		margin: 0 0 14px;
		padding: 6px 10px 8px;
		border: 1px solid var(--border-color);
		border-radius: 8px;
		background: var(--bg-secondary);
	}
	.ag-add:focus-within { border-color: var(--accent); }
	.ag-add-head { display: flex; }
	.ag-add-inbox {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		max-width: 100%;
		padding: 2px 4px;
		margin-left: -4px;
		border: none;
		border-radius: 4px;
		background: transparent;
		color: var(--text-secondary);
		font-family: inherit;
		font-size: 11px;
		cursor: pointer;
	}
	.ag-add-inbox:hover { background: var(--bg-hover); color: var(--text-primary); }
	.ag-add-inbox span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.ag-add-row { display: flex; align-items: center; gap: 6px; }
	.ag-add-input {
		flex: 1;
		min-width: 0;
		padding: 4px 0;
		border: none;
		background: transparent;
		color: var(--text-primary);
		font-family: inherit;
		font-size: 14px;
	}
	.ag-add-input:focus { outline: none; }
	.ag-add-input::placeholder { color: var(--text-tertiary); }
	.ag-add-btn {
		display: flex;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		flex-shrink: 0;
		border: none;
		border-radius: 6px;
		background: var(--accent);
		color: #fff;
		cursor: pointer;
	}
	.ag-add-btn:disabled { background: transparent; color: var(--text-tertiary); cursor: default; }
	.ag-add-preview {
		margin-top: 2px;
		font-size: 11px;
		font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
		color: var(--text-secondary);
		overflow-wrap: anywhere;
	}
	.ag-add-error { margin-top: 4px; font-size: 12px; color: #ef4444; }
	.ag-inbox-menu {
		display: flex;
		flex-direction: column;
		gap: 6px;
		margin: 4px 0 8px;
		padding-bottom: 8px;
		border-bottom: 1px solid var(--border-color);
	}
	.ag-inbox-input {
		padding: 5px 8px;
		border: 1px solid var(--border-color);
		border-radius: 5px;
		background: var(--bg-primary);
		color: var(--text-primary);
		font-family: inherit;
		font-size: 13px;
	}
	.ag-inbox-input:focus { outline: none; border-color: var(--accent); }
	.ag-inbox-hint { margin: 0; font-size: 11px; color: var(--text-tertiary); }
	/* 16px keeps iOS from zooming the page when the field takes focus. */
	.tasks-view.mobile .ag-add-input, .tasks-view.mobile .ag-inbox-input { font-size: 16px; min-height: 36px; }
	.tasks-view.mobile .ag-add-btn { width: 40px; height: 40px; }
	.tasks-view.mobile .ag-add-inbox { min-height: 32px; font-size: 12px; }
	.ag-row {
		display: flex;
		gap: 10px;
		padding: 0 2px;
	}
	.ag-rail {
		display: flex;
		flex-direction: column;
		align-items: center;
		flex-shrink: 0;
		padding-top: 3px;
	}
	.ag-check {
		position: relative;
		width: 16px;
		height: 16px;
		padding: 0;
		border: 1.5px solid var(--text-tertiary);
		border-radius: 50%;
		background: transparent;
		color: #ef4444;
		font-size: 10px;
		font-weight: 700;
		line-height: 1;
		cursor: pointer;
		flex-shrink: 0;
	}
	.ag-check:hover { border-color: var(--accent); }
	.ag-row.late .ag-check { border-color: #ef4444; }
	.ag-check.checked { background: var(--accent); border-color: var(--accent); }
	.ag-check.checked::after {
		content: '';
		position: absolute;
		left: 4.5px;
		top: 1.5px;
		width: 4px;
		height: 8px;
		border: solid #fff;
		border-width: 0 2px 2px 0;
		transform: rotate(45deg);
	}
	.ag-line {
		flex: 1;
		width: 1px;
		min-height: 10px;
		margin: 3px 0;
		background: var(--border-color);
	}
	.ag-main {
		flex: 1;
		min-width: 0;
		padding-bottom: 10px;
		cursor: pointer;
	}
	.ag-text {
		font-size: 14px;
		line-height: 1.4;
		color: var(--text-primary);
		overflow-wrap: anywhere;
	}
	.ag-row.done .ag-text { text-decoration: line-through; color: var(--text-tertiary); }
	.ag-meta {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 2px 10px;
		margin-top: 2px;
	}
	.ag-chip {
		display: inline-flex;
		align-items: center;
		gap: 3px;
		min-width: 0;
		max-width: 100%;
		padding: 0;
		border: none;
		background: transparent;
		color: var(--text-tertiary);
		font-family: inherit;
		font-size: 11px;
		line-height: 1.6;
	}
	.ag-chip svg { flex-shrink: 0; }
	.ag-chip span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.ag-due { cursor: pointer; }
	.ag-due:hover { color: var(--text-primary); }
	.ag-row.late .ag-due { color: #ef4444; }
	.ag-note { color: var(--accent); }
	.prio-text-high { color: #ef4444; font-weight: 600; }
	.prio-text-med { color: #f59e0b; font-weight: 600; }
	.prio-text-low { color: #64748b; font-weight: 600; }
	.tasks-view.mobile .agenda-pane { padding: 4px 16px 32px; }
	.tasks-view.mobile .ag-text { font-size: 15px; }
	.tasks-view.mobile .ag-chip { font-size: 12px; }
	.tasks-view.mobile .ag-main { padding-bottom: 14px; }
	/* Same idea as the list: a thumb-sized tap area around the small circle. */
	.tasks-view.mobile .ag-check::before {
		content: '';
		position: absolute;
		inset: -14px -8px -14px -14px;
	}
	.tasks-view.mobile .ag-due { min-height: 28px; }
</style>
