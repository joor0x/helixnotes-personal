import { isTaskOverdue, taskDueKey } from './task-filter.ts';

export interface AgendaTask {
  text: string;
  completed: boolean;
  due: string | null;
  due_time?: string | null;
}

export interface AgendaDay<T> {
  date: string;
  tasks: T[];
}

export interface Agenda<T> {
  /** Late and still open, oldest first. Shown under today. */
  overdue: T[];
  /** Due today and not late. */
  today: T[];
  /** Later days in order, each with its tasks. */
  upcoming: AgendaDay<T>[];
  /** No due date. */
  unplanned: T[];
}

function byDue<T extends AgendaTask>(a: T, b: T): number {
  if (a.completed !== b.completed) return a.completed ? 1 : -1;
  const ak = taskDueKey(a.due, a.due_time ?? null);
  const bk = taskDueKey(b.due, b.due_time ?? null);
  if (ak !== bk) return ak < bk ? -1 : 1;
  return a.text.localeCompare(b.text);
}

/**
 * Group tasks by day for the agenda. Completed tasks of past days have nothing left
 * to plan and are left out; completed tasks of today and later stay in their day.
 */
export function buildAgenda<T extends AgendaTask>(tasks: readonly T[], today: string, nowTime: string): Agenda<T> {
  const agenda: Agenda<T> = { overdue: [], today: [], upcoming: [], unplanned: [] };
  const days = new Map<string, T[]>();
  for (const task of tasks) {
    if (!task.due) agenda.unplanned.push(task);
    else if (isTaskOverdue(task.due, task.due_time ?? null, task.completed, today, nowTime)) agenda.overdue.push(task);
    else if (task.due === today) agenda.today.push(task);
    else if (task.due > today) {
      const day = days.get(task.due);
      if (day) day.push(task);
      else days.set(task.due, [task]);
    }
  }
  agenda.overdue.sort(byDue);
  agenda.today.sort(byDue);
  agenda.unplanned.sort(byDue);
  agenda.upcoming = [...days.keys()].sort().map(date => ({ date, tasks: days.get(date)!.sort(byDue) }));
  return agenda;
}

/** Whole calendar days from `from` to `to` (both YYYY-MM-DD); negative when `to` is earlier. */
export function daysBetween(from: string, to: string): number {
  const utc = (date: string) => {
    const [y, m, d] = date.split('-').map(Number);
    return Date.UTC(y, m - 1, d);
  };
  return Math.round((utc(to) - utc(from)) / 86_400_000);
}
