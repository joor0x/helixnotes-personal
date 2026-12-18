import * as vscode from 'vscode';
import { parseRepeat, canonicalRepeat } from '../../../src/lib/utils/task-recurrence.ts';
import { daysBetween } from '../../../src/lib/utils/task-agenda.ts';

const t = vscode.l10n.t;

function localDate(date: string): Date {
  const [year, month, day] = date.split('-').map(Number);
  return new Date(year, month - 1, day);
}

/** `19 dic`, with the year when it is not this one. */
export function shortDate(date: string, today: string): string {
  const sameYear = date.slice(0, 4) === today.slice(0, 4);
  return new Intl.DateTimeFormat(vscode.env.language, { day: 'numeric', month: 'short', ...(sameYear ? {} : { year: 'numeric' }) }).format(localDate(date));
}

/** `Tomorrow`, or `sábado, 19 dic` for later days. */
export function dayLabel(date: string, today: string): string {
  const distance = daysBetween(today, date);
  if (distance === 0) return t('Today');
  if (distance === 1) return t('Tomorrow');
  if (distance === -1) return t('Yesterday');
  const sameYear = date.slice(0, 4) === today.slice(0, 4);
  return new Intl.DateTimeFormat(vscode.env.language, { weekday: 'long', day: 'numeric', month: 'short', ...(sameYear ? {} : { year: 'numeric' }) }).format(localDate(date));
}

/** `2026-12-19T09:30` -> `Tomorrow 09:30`. */
export function whenLabel(value: string, today: string): string {
  const [date, time] = value.split('T');
  return time ? `${dayLabel(date, today)} ${time}` : dayLabel(date, today);
}

export function repeatLabel(value: string): string {
  const rule = parseRepeat(value);
  if (!rule) return value;
  if (rule.unit === 'weekdays') return t('Weekdays');
  if (rule.count === 1) {
    return { daily: t('Daily'), weekly: t('Weekly'), monthly: t('Monthly'), yearly: t('Yearly') }[canonicalRepeat(rule) as 'daily' | 'weekly' | 'monthly' | 'yearly'];
  }
  switch (rule.unit) {
    case 'd': return t('Every {0} days', rule.count);
    case 'w': return t('Every {0} weeks', rule.count);
    case 'm': return t('Every {0} months', rule.count);
    default: return t('Every {0} years', rule.count);
  }
}

export function priorityLabel(priority: 'high' | 'med' | 'low'): string {
  return { high: t('High'), med: t('Medium'), low: t('Low') }[priority];
}
