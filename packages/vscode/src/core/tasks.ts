/**
 * Tasks as HelixNotes reads and writes them: Markdown checkboxes with `due:`, `remind:`,
 * `repeat:`, `!priority` and `#tag` tokens. Mirrors `parse_note_tasks` and the `set_task_*`
 * commands in `src-tauri/src/commands.rs`, and reuses the app's own recurrence rules.
 */
import { nextOccurrenceText, parseRepeat, canonicalRepeat } from '../../../../src/lib/utils/task-recurrence.ts';
import { filenameToTitle, readNoteHead } from './frontmatter.ts';

export interface Task {
  notePath: string;
  noteTitle: string;
  /** Line in the file, from 0. */
  line: number;
  rawLine: string;
  text: string;
  completed: boolean;
  due: string | null;
  due_time: string | null;
  remind: string | null;
  repeat: string | null;
  tags: string[];
  priority: 'high' | 'med' | 'low' | null;
}

export interface NoteTasks {
  title: string;
  /** `hide-tasks: true` in the frontmatter: the note's tasks stay out of the view. */
  hidden: boolean;
  tasks: Task[];
}

const TASK_RE = /^\s*[-*]\s\[([ xX])\]\s+(.+?)\s*$/;
const CHECKBOX_RE = /^(\s*[-*]\s)\[[xX ]\]/;
const PRIORITY_RE = /(?:^|\s)!(high|medium|med|low)\b/gi;
const DUE_RE = /\bdue:(\d{4}-\d{2}-\d{2})(?:T(\d{2}:\d{2}))?\b/g;
const REMIND_RE = /\bremind:(\d{4}-\d{2}-\d{2}T\d{2}:\d{2})\b/g;
const REPEAT_RE = /\brepeat:(daily|weekly|monthly|yearly|weekdays|[1-9]\d{0,2}[dwmy])\b/gi;
const TAG_RE = /(?:^|\s)#([\p{L}\p{N}_][\p{L}\p{N}_/-]*)/gu;

const first = (re: RegExp, text: string) => new RegExp(re.source, re.flags.replace('g', '')).exec(text);

export function splitLines(text: string): { lines: string[]; eol: string } {
  const eol = text.includes('\r\n') ? '\r\n' : '\n';
  return { lines: text.split(/\r?\n/), eol };
}

function inlineTags(content: string): string[] {
  const tags: string[] = [];
  for (const match of content.matchAll(TAG_RE)) {
    const tag = match[1].replace(/[/-]+$/, '');
    if (tag && !tags.some((known) => known.toLowerCase() === tag.toLowerCase())) tags.push(tag);
  }
  return tags;
}

/** The task on one line, or null when the line is not a task (or has no words yet). */
export function parseTaskLine(line: string): Omit<Task, 'notePath' | 'noteTitle' | 'line' | 'tags'> & { tags: string[] } | null {
  const match = TASK_RE.exec(line);
  if (!match) return null;
  const content = match[2];
  const due = first(DUE_RE, content);
  const remind = first(REMIND_RE, content);
  const repeat = first(REPEAT_RE, content);
  const rule = repeat ? parseRepeat(repeat[1]) : null;
  const priority = first(PRIORITY_RE, content)?.[1].toLowerCase() ?? null;
  const text = content
    .replace(DUE_RE, '')
    .replace(REMIND_RE, '')
    .replace(REPEAT_RE, '')
    .replace(PRIORITY_RE, ' ')
    .split(/\s+/)
    .filter(Boolean)
    .join(' ');
  if (!text) return null;
  return {
    rawLine: line,
    text,
    completed: match[1] !== ' ',
    due: due?.[1] ?? null,
    due_time: due?.[2] ?? null,
    remind: remind?.[1] ?? null,
    repeat: rule ? canonicalRepeat(rule) : null,
    tags: inlineTags(content),
    priority: priority === 'medium' ? 'med' : (priority as Task['priority']),
  };
}

export function parseNoteTasks(raw: string, notePath: string, filename: string): NoteTasks {
  const head = readNoteHead(raw);
  const title = head.title ?? filenameToTitle(filename);
  const tasks: Task[] = [];
  // Frontmatter lines are never tasks, but line numbers count from the top of the file.
  const skipped = raw.slice(0, head.bodyStart).split('\n').length - 1;
  const { lines } = splitLines(raw);
  for (let line = skipped; line < lines.length; line++) {
    const task = parseTaskLine(lines[line]);
    if (!task) continue;
    const tags = [...head.tags];
    for (const tag of task.tags) {
      if (!tags.some((known) => known.toLowerCase() === tag.toLowerCase())) tags.push(tag);
    }
    tasks.push({ ...task, notePath, noteTitle: title, line, tags });
  }
  return { title, hidden: head.hideTasks, tasks };
}

/** Where the task is now: its line when unchanged, else the first line with the same text. */
export function findTaskLine(lines: readonly string[], line: number, rawLine: string): number {
  return lines[line] === rawLine ? line : lines.indexOf(rawLine);
}

function toggleCheckbox(line: string, done: boolean): string {
  return done ? line.replace('[ ]', '[x]') : line.replace(/\[[xX]\]/, '[ ]');
}

/**
 * Check or uncheck the task at `index`. Completing a recurring task also opens its next
 * occurrence on the line above, so the completed line keeps its subtasks. Null when the
 * task was already in that state.
 */
export function applyTaskDone(lines: readonly string[], index: number, done: boolean, now: Date): string[] | null {
  const toggled = toggleCheckbox(lines[index], done);
  if (toggled === lines[index]) return null;
  const result = [...lines];
  result[index] = toggled;
  const checkbox = CHECKBOX_RE.exec(lines[index]);
  if (done && checkbox) {
    const prefix = `${checkbox[1]}[ ]`;
    const next = nextOccurrenceText(lines[index].slice(checkbox[0].length), now);
    if (next !== null) result.splice(index, 0, prefix + next);
  }
  return result;
}

export function setPriorityOnLine(line: string, priority: Task['priority']): string {
  const stripped = line.replace(PRIORITY_RE, '').trimEnd();
  return priority ? `${stripped} !${priority}` : stripped;
}

/** Replace (or with null, remove) a `due:`, `remind:` or `repeat:` token on a task line. */
export function setTokenOnLine(line: string, key: 'due' | 'remind' | 'repeat', value: string | null): string {
  const shape = key === 'repeat'
    ? '(?:daily|weekly|monthly|yearly|weekdays|[1-9]\\d{0,2}[dwmy])'
    : '\\d{4}-\\d{2}-\\d{2}(?:T\\d{2}:\\d{2})?';
  const stripped = line.replace(new RegExp(`(?:^|\\s)${key}:${shape}\\b`, key === 'repeat' ? 'gi' : 'g'), '').trimEnd();
  return value ? `${stripped} ${key}:${value}` : stripped;
}

/** The note with one more open task as its last line. */
export function appendTask(raw: string, text: string): string {
  const task = text.split(/\s+/).filter(Boolean).join(' ');
  if (!task) throw new Error('The task is empty');
  const eol = raw.includes('\r\n') ? '\r\n' : '\n';
  const { bodyStart } = readNoteHead(raw);
  const body = raw.slice(bodyStart).trimEnd();
  if (!body) return `${raw.slice(0, bodyStart)}- [ ] ${task}${eol}`;
  return `${raw.slice(0, bodyStart)}${body}${eol}- [ ] ${task}${eol}`;
}
