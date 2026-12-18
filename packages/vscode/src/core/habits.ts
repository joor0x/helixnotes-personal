/**
 * Habits: each note in the vault's habits folder is a habit, and its `entries` frontmatter
 * lists the days it was done (the format of Obsidian's Habit Tracker 21). Mirrors
 * `habit_entries` and `toggle_habit_entry` in `src-tauri/src/vault/frontmatter.rs`.
 */
import { frontmatterFences, readKey } from './frontmatter.ts';

export interface Habit {
  path: string;
  title: string;
  /** Days done, YYYY-MM-DD, sorted. */
  entries: string[];
}

export function isHabitDate(value: string): boolean {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!match) return false;
  const date = new Date(Date.UTC(+match[1], +match[2] - 1, +match[3]));
  return date.getUTCMonth() === +match[2] - 1 && date.getUTCDate() === +match[3];
}

function entryValues(raw: string): string[] {
  const fences = frontmatterFences(raw);
  if (!fences) return [];
  const value = readKey(raw.slice(fences.yamlStart, fences.yamlEnd), 'entries')?.value;
  return Array.isArray(value) ? value.map((day) => day.trim()) : [];
}

/** The days in the note's `entries` list, sorted and without duplicates. */
export function habitEntries(raw: string): string[] {
  return [...new Set(entryValues(raw).filter(isHabitDate))].sort();
}

/**
 * Add `date` to the note's `entries` list, or remove it when present. Only the `entries`
 * lines change; the body and every other key keep their bytes.
 */
export function toggleHabitEntry(raw: string, date: string): { raw: string; done: boolean } {
  if (!isHabitDate(date)) throw new Error('The date must be YYYY-MM-DD');
  const fences = frontmatterFences(raw);
  const eol = raw.includes('\r\n') ? '\r\n' : '\n';
  if (!fences) return { raw: `---${eol}entries:${eol}- ${date}${eol}---${eol}${raw}`, done: true };

  const yaml = raw.slice(fences.yamlStart, fences.yamlEnd);
  const block = readKey(yaml, 'entries');
  const before = Array.isArray(block?.value) ? block.value.map((day) => day.trim()) : [];
  const values = before.filter((day) => day !== date);
  const done = values.length === before.length;
  if (done) values.push(date);
  values.sort();
  const written = values.length ? `entries:${eol}${values.map((day) => `- ${day}${eol}`).join('')}` : `entries: []${eol}`;
  const from = block ? block.from : yaml.length;
  const to = block ? block.to : yaml.length;
  // A key that is the last line of the block keeps the line break before the closing fence.
  const lead = from > 0 && !yaml.slice(0, from).endsWith('\n') ? eol : '';
  const newYaml = yaml.slice(0, from) + lead + written + yaml.slice(to);
  return { raw: raw.slice(0, fences.yamlStart) + newYaml + raw.slice(fences.yamlEnd), done };
}

export function addDays(date: string, amount: number): string {
  const [year, month, day] = date.split('-').map(Number);
  return new Date(Date.UTC(year, month - 1, day + amount)).toISOString().slice(0, 10);
}

/** Consecutive days done up to today; a day still open today does not break the run. */
export function streak(entries: readonly string[], today: string): number {
  const done = new Set(entries);
  let cursor = done.has(today) ? today : addDays(today, -1);
  let count = 0;
  while (done.has(cursor)) {
    count += 1;
    cursor = addDays(cursor, -1);
  }
  return count;
}

/** A new habit note: a title and no days yet. */
export function newHabitNote(title: string): string {
  return `---\ntitle: ${JSON.stringify(title)}\nentries: []\n---\n`;
}
