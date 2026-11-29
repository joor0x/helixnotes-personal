<script lang="ts">
	import TasksView from '../../src/lib/components/TasksView.svelte';
	import { appConfig, tasksLayout } from '../../src/lib/stores/app';
	import { formatLocalDate } from '../../src/lib/utils/time';
	import type { AppConfig, TaskItem } from '../../src/lib/types';

	const day = (offset: number) => { const d = new Date(); d.setDate(d.getDate() + offset); return formatLocalDate(d); };
	const task = (line: number, text: string, due: string | null, extra: Partial<TaskItem> = {}): TaskItem =>
		({ note_path: '/vault/Inbox.md', note_title: 'Inbox', line, raw_line: `- [ ] ${text}`, text, completed: false, due, priority: null, tags: ['taskido'], ...extra });
	let tasks: TaskItem[] = [
		task(1, 'Renew passport', day(-18)),
		task(2, 'Pack the backpack', day(-5), { due_time: '08:00', priority: 'high' }),
		task(3, 'Water the plants', day(0)),
		task(4, 'Call the dentist', day(2), { repeat: 'weekly' }),
		task(5, 'Book the trip', day(4)),
		task(6, 'Someday maybe', null),
	];
	const toggled: string[] = [];
	appConfig.set({ active_vault: '/vault', active_bookmark_id: null, vaults: [{ path: '/vault', name: 'Vault' }], language: 'en', theme: 'dark' } as AppConfig);
	tasksLayout.set('agenda');
	const added: string[] = [];
	let inbox: string | null = null;
	(window as any).__TAURI_INTERNALS__.invoke = async (command: string, args: any) => {
		if (command === 'get_tasks') return tasks;
		if (command === 'plugin:event|listen') return 1;
		if (command === 'set_tasks_inbox') { inbox = args.note ? `${args.note}.md` : null; return inbox; }
		return undefined;
	};
	async function onAddTask(text: string) {
		added.push(text);
		tasks = [...tasks, task(100 + added.length, text.replace(/\s+(due|remind|repeat):\S+/g, ''), /due:(\d{4}-\d{2}-\d{2})/.exec(text)?.[1] ?? null)];
		return '/vault/Inbox.md';
	}
	async function onToggleTask(t: TaskItem) {
		toggled.push(t.text);
		tasks = tasks.map((item) => (item.line === t.line ? { ...item, completed: !item.completed } : item));
	}
	Object.assign(window, { tasksAgendaFixture: { toggled: () => [...toggled], added: () => [...added], inbox: () => inbox, day } });
</script>
<main><TasksView {onToggleTask} {onAddTask} /></main>
<style>
	:global(:root){--bg-primary:#1e1e1e;--bg-secondary:#2a2a2a;--bg-tertiary:#333;--bg-hover:#303030;--text-primary:#e6e6e6;--text-secondary:#b0b0b0;--text-tertiary:#8a8a8a;--accent:#4aa3df;--border-color:#3c3c3c;}
	:global(body){margin:0;font-family:system-ui,sans-serif;background:var(--bg-primary);color:var(--text-primary);}
	main{height:100vh;}
</style>
