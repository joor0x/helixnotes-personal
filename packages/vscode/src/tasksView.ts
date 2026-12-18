import * as vscode from 'vscode';
import { buildAgenda } from '../../../src/lib/utils/task-agenda.ts';
import { collectTaskTags, formatLocalTime, isTaskOverdue, matchesTaskTag, taskDueKey } from '../../../src/lib/utils/task-filter.ts';
import { formatLocalDate } from '../../../src/lib/utils/time.ts';
import type { Task } from './core/tasks.ts';
import type { Vault } from './vault.ts';
import { dayLabel, priorityLabel, repeatLabel, shortDate, whenLabel } from './format.ts';

const t = vscode.l10n.t;

export type Grouping = 'day' | 'note';

interface GroupNode {
  kind: 'group';
  id: string;
  label: string;
  description?: string;
  icon: vscode.ThemeIcon;
  collapsed: boolean;
  tasks: Task[];
  /** Open this note when the group is a note. */
  note?: string;
}

interface TaskNode {
  kind: 'task';
  task: Task;
}

export type Node = GroupNode | TaskNode;

const PRIORITY_COLORS = { high: 'charts.red', med: 'charts.yellow', low: 'charts.blue' } as const;

export class TasksProvider implements vscode.TreeDataProvider<Node> {
  private readonly changed = new vscode.EventEmitter<void>();
  readonly onDidChangeTreeData = this.changed.event;

  grouping: Grouping = 'day';
  showCompleted = false;
  tag = '';

  constructor(private readonly vault: Vault) {}

  refresh(): void {
    this.changed.fire();
  }

  private clock(): { today: string; nowTime: string } {
    const now = new Date();
    return { today: formatLocalDate(now), nowTime: formatLocalTime(now) };
  }

  /** Every task the filters let through. */
  visibleTasks(): Task[] {
    return this.vault.tasks().filter((task) => (this.showCompleted || !task.completed) && matchesTaskTag(task.tags, this.tag));
  }

  tags(): string[] {
    return collectTaskTags(this.vault.tasks());
  }

  /** Open tasks that are late, and open tasks due today. */
  counts(): { overdue: number; today: number } {
    const { today, nowTime } = this.clock();
    let overdue = 0;
    let dueToday = 0;
    for (const task of this.vault.tasks()) {
      if (task.completed || !task.due) continue;
      if (isTaskOverdue(task.due, task.due_time, false, today, nowTime)) overdue += 1;
      else if (task.due === today) dueToday += 1;
    }
    return { overdue, today: dueToday };
  }

  async getChildren(node?: Node): Promise<Node[]> {
    if (node) return node.kind === 'group' ? node.tasks.map((task) => ({ kind: 'task', task })) : [];
    await this.vault.load();
    const tasks = this.visibleTasks();
    return this.grouping === 'note' ? this.byNote(tasks) : this.byDay(tasks);
  }

  private byDay(tasks: Task[]): GroupNode[] {
    const { today, nowTime } = this.clock();
    const agenda = buildAgenda(tasks, today, nowTime);
    const groups: GroupNode[] = [];
    const count = (list: Task[]) => String(list.filter((task) => !task.completed).length || '');
    if (agenda.overdue.length) {
      groups.push({ kind: 'group', id: 'overdue', label: t('Overdue'), description: count(agenda.overdue), icon: new vscode.ThemeIcon('warning', new vscode.ThemeColor('list.warningForeground')), collapsed: false, tasks: agenda.overdue });
    }
    groups.push({ kind: 'group', id: 'today', label: t('Today'), description: [shortDate(today, today), count(agenda.today)].filter(Boolean).join(' · '), icon: new vscode.ThemeIcon('star-full'), collapsed: false, tasks: agenda.today });
    for (const day of agenda.upcoming) {
      groups.push({ kind: 'group', id: `day:${day.date}`, label: dayLabel(day.date, today), description: count(day.tasks), icon: new vscode.ThemeIcon('calendar'), collapsed: false, tasks: day.tasks });
    }
    if (agenda.unplanned.length) {
      groups.push({ kind: 'group', id: 'unplanned', label: t('No date'), description: count(agenda.unplanned), icon: new vscode.ThemeIcon('circle-large-outline'), collapsed: agenda.unplanned.length > 12, tasks: agenda.unplanned });
    }
    return groups;
  }

  private byNote(tasks: Task[]): GroupNode[] {
    const notes = new Map<string, Task[]>();
    for (const task of tasks) {
      const list = notes.get(task.notePath);
      if (list) list.push(task);
      else notes.set(task.notePath, [task]);
    }
    return [...notes.entries()]
      .map(([note, list]): GroupNode => {
        const folder = this.vault.relative(vscode.Uri.parse(note))?.split('/').slice(0, -1).join('/');
        return {
          kind: 'group',
          id: `note:${note}`,
          label: list[0].noteTitle,
          description: [folder, String(list.filter((task) => !task.completed).length || '')].filter(Boolean).join(' · '),
          icon: new vscode.ThemeIcon('note'),
          collapsed: false,
          tasks: list.sort((a, b) => a.line - b.line),
          note,
        };
      })
      .sort((a, b) => a.label.localeCompare(b.label) || a.id.localeCompare(b.id));
  }

  getTreeItem(node: Node): vscode.TreeItem {
    if (node.kind === 'group') {
      const item = new vscode.TreeItem(node.label, node.collapsed ? vscode.TreeItemCollapsibleState.Collapsed : vscode.TreeItemCollapsibleState.Expanded);
      item.id = `${this.grouping}:${node.id}`;
      item.description = node.description;
      item.iconPath = node.icon;
      item.contextValue = 'group';
      if (node.note) item.resourceUri = vscode.Uri.parse(node.note);
      return item;
    }
    const { task } = node;
    const { today } = this.clock();
    const item = new vscode.TreeItem(task.text, vscode.TreeItemCollapsibleState.None);
    item.id = `${this.grouping}:${task.notePath}#${task.line}`;
    item.checkboxState = task.completed ? vscode.TreeItemCheckboxState.Checked : vscode.TreeItemCheckboxState.Unchecked;
    item.contextValue = 'task';
    if (task.priority) item.iconPath = new vscode.ThemeIcon('circle-filled', new vscode.ThemeColor(PRIORITY_COLORS[task.priority]));
    item.description = this.describe(task, today);
    item.tooltip = this.tooltip(task, today);
    item.command = { command: 'helixnotes.task.open', title: t('Open note'), arguments: [node] };
    return item;
  }

  private describe(task: Task, today: string): string {
    const parts: string[] = [];
    if (task.due) {
      // Inside a day group only the time (or how late it is) adds anything.
      if (this.grouping === 'note' || task.due < today) parts.push(`${shortDate(task.due, today)}${task.due_time ? ` ${task.due_time}` : ''}`);
      else if (task.due_time) parts.push(task.due_time);
    }
    if (task.repeat) parts.push(`↻ ${repeatLabel(task.repeat)}`);
    if (task.remind) parts.push(`⏰ ${whenLabel(task.remind, today)}`);
    if (this.grouping === 'day') parts.push(task.noteTitle);
    return parts.join(' · ');
  }

  private tooltip(task: Task, today: string): vscode.MarkdownString {
    const escape = (text: string) => text.replace(/[\\`*_{}[\]()#+\-.!|<>~]/g, '\\$&');
    const lines = [`**${escape(task.text)}**`, ''];
    const path = this.vault.relative(vscode.Uri.parse(task.notePath)) ?? task.noteTitle;
    lines.push(`$(note) ${escape(path)}:${task.line + 1}`);
    if (task.due) lines.push(`$(calendar) ${escape(whenLabel(taskDueKey(task.due, task.due_time).replace('T99:99', ''), today))}`);
    if (task.remind) lines.push(`$(bell) ${escape(whenLabel(task.remind, today))}`);
    if (task.repeat) lines.push(`$(sync) ${escape(repeatLabel(task.repeat))}`);
    if (task.priority) lines.push(`$(flag) ${escape(priorityLabel(task.priority))}`);
    if (task.tags.length) lines.push(`$(tag) ${task.tags.map((tag) => escape(`#${tag}`)).join(' ')}`);
    return new vscode.MarkdownString(lines.join('  \n'), true);
  }
}
