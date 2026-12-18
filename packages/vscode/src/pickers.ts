import * as vscode from 'vscode';
import { parseQuickTask } from '../../../src/lib/utils/task-quick-add.ts';
import { REPEAT_PRESETS, parseRepeat, canonicalRepeat } from '../../../src/lib/utils/task-recurrence.ts';
import { formatLocalDate } from '../../../src/lib/utils/time.ts';
import type { Task } from './core/tasks.ts';
import { priorityLabel, repeatLabel, whenLabel } from './format.ts';

const t = vscode.l10n.t;

interface ValueItem<T> extends vscode.QuickPickItem {
  value: T;
}

/**
 * A quick pick with presets where whatever is typed is read as well ("friday at 9",
 * "in 2 days"). Resolves to the chosen value, null to clear it, undefined when cancelled.
 */
function pickTyped(options: {
  title: string;
  placeholder: string;
  presets: ValueItem<string | null>[];
  parse: (typed: string) => ValueItem<string> | null;
}): Promise<string | null | undefined> {
  return new Promise((resolve) => {
    const pick = vscode.window.createQuickPick<ValueItem<string | null>>();
    pick.title = options.title;
    pick.placeholder = options.placeholder;
    pick.matchOnDescription = true;
    pick.items = options.presets;
    let result: string | null | undefined;
    pick.onDidChangeValue((typed) => {
      const parsed = typed.trim() ? options.parse(typed.trim()) : null;
      pick.items = parsed ? [{ ...parsed, alwaysShow: true }, ...options.presets] : options.presets;
    });
    pick.onDidAccept(() => {
      const chosen = pick.selectedItems[0] ?? pick.activeItems[0];
      if (!chosen) return;
      result = chosen.value;
      pick.hide();
    });
    pick.onDidHide(() => {
      pick.dispose();
      resolve(result);
    });
    pick.show();
  });
}

function inDays(now: Date, days: number): string {
  return formatLocalDate(new Date(now.getFullYear(), now.getMonth(), now.getDate() + days));
}

export function pickDue(task: Task): Promise<string | null | undefined> {
  const now = new Date();
  const today = formatLocalDate(now);
  const preset = (label: string, value: string): ValueItem<string> => ({ label, description: value, value });
  const presets: ValueItem<string | null>[] = [
    preset(t('Today'), today),
    preset(t('Tomorrow'), inDays(now, 1)),
    preset(t('In a week'), inDays(now, 7)),
  ];
  if (task.due) presets.push({ label: t('No due date'), description: t('Remove {0}', `due:${task.due}${task.due_time ? `T${task.due_time}` : ''}`), value: null });
  return pickTyped({
    title: t('Due date: {0}', task.text),
    placeholder: t('Type a date: friday, in 3 days, 24/12, tomorrow at 9…'),
    presets,
    parse: (typed) => {
      const quick = parseQuickTask(`x due ${typed}`, new Date());
      if (!quick.due || quick.text !== 'x') return null;
      const value = quick.dueTime ? `${quick.due}T${quick.dueTime}` : quick.due;
      return { label: whenLabel(value, today), description: value, value };
    },
  });
}

export function pickRemind(task: Task): Promise<string | null | undefined> {
  const now = new Date();
  const today = formatLocalDate(now);
  const preset = (label: string, value: string): ValueItem<string> => ({ label, description: value, value });
  const pad = (value: number) => String(value).padStart(2, '0');
  const inAnHour = new Date(now.getTime() + 3_600_000);
  const presets: ValueItem<string | null>[] = [
    preset(t('In an hour'), `${formatLocalDate(inAnHour)}T${pad(inAnHour.getHours())}:${pad(inAnHour.getMinutes())}`),
    preset(t('Tomorrow at 09:00'), `${inDays(now, 1)}T09:00`),
  ];
  if (task.due) presets.unshift(preset(t('When it is due'), `${task.due}T${task.due_time ?? '09:00'}`));
  if (task.remind) presets.push({ label: t('No reminder'), description: t('Remove {0}', `remind:${task.remind}`), value: null });
  return pickTyped({
    title: t('Reminder: {0}', task.text),
    placeholder: t('Type when: tomorrow at 9, friday 18:30, in 2 hours…'),
    presets,
    parse: (typed) => {
      const quick = parseQuickTask(`x remind ${typed}`, new Date());
      if (!quick.remind || quick.text !== 'x') return null;
      return { label: whenLabel(quick.remind, today), description: quick.remind, value: quick.remind };
    },
  });
}

export function pickRepeat(task: Task): Promise<string | null | undefined> {
  const presets: ValueItem<string | null>[] = REPEAT_PRESETS.map((value) => ({ label: repeatLabel(value), description: value, value }));
  if (task.repeat) presets.push({ label: t('Does not repeat'), description: t('Remove {0}', `repeat:${task.repeat}`), value: null });
  return pickTyped({
    title: t('Repeat: {0}', task.text),
    placeholder: t('Type a rule: every 3 days, 2w, monthly…'),
    presets,
    parse: (typed) => {
      const direct = parseRepeat(typed);
      const quick = direct ? null : parseQuickTask(`x ${typed}`, new Date());
      const value = direct ? canonicalRepeat(direct) : quick?.text === 'x' ? quick.repeat : null;
      return value ? { label: repeatLabel(value), description: value, value } : null;
    },
  });
}

export async function pickPriority(task: Task): Promise<Task['priority'] | undefined> {
  const items: ValueItem<Task['priority']>[] = (['high', 'med', 'low'] as const).map((value) => ({
    label: priorityLabel(value),
    description: `!${value}`,
    value,
    picked: task.priority === value,
  }));
  items.push({ label: t('No priority'), value: null });
  const chosen = await vscode.window.showQuickPick(items, { title: t('Priority: {0}', task.text) });
  return chosen ? chosen.value : undefined;
}

/**
 * The quick-add box. It stays open after each task so several can be written in a row;
 * the line that will be written is shown while typing. Esc closes it.
 */
export function quickAdd(options: { title: string; add: (line: string) => Promise<void> }): void {
  const input = vscode.window.createInputBox();
  input.title = options.title;
  input.placeholder = t('Call mum due tomorrow at 9 every week !high #home');
  input.prompt = t('Enter adds the task and keeps the box open. Esc closes it.');
  const preview = (typed: string) => {
    if (!typed.trim()) {
      input.validationMessage = undefined;
      return null;
    }
    const quick = parseQuickTask(typed, new Date());
    input.validationMessage = quick.line
      ? { message: `- [ ] ${quick.line}`, severity: vscode.InputBoxValidationSeverity.Info }
      : { message: t('The task needs some text'), severity: vscode.InputBoxValidationSeverity.Warning };
    return quick.line || null;
  };
  input.onDidChangeValue(preview);
  input.onDidAccept(async () => {
    const line = preview(input.value);
    if (!line) return;
    input.busy = true;
    input.enabled = false;
    try {
      await options.add(line);
      input.value = '';
      input.validationMessage = undefined;
    } catch (error) {
      input.validationMessage = { message: error instanceof Error ? error.message : String(error), severity: vscode.InputBoxValidationSeverity.Error };
    } finally {
      input.busy = false;
      input.enabled = true;
      input.show();
    }
  });
  input.onDidHide(() => input.dispose());
  input.show();
}
