import { formatLocalDate } from './time.ts';

/**
 * Quick-add parsing: plain phrases after a keyword become the task's `due:`, `remind:` and
 * `repeat:` tokens. Rule based (English, Spanish and Catalan words), no network and no AI:
 *
 *   "call mum due in 2 days"                       -> call mum due:2026-12-01
 *   "report due 2026-12-01 remind 2026-12-01 09:30" -> report due:2026-12-01 remind:2026-12-01T09:30
 *   "regar plantas para mañana a las 9 cada semana" -> regar plantas due:…T09:00 repeat:weekly
 *
 * A keyword that is not followed by something it understands stays in the task text.
 */
export interface QuickTask {
  /** Task text without the phrases that were understood. */
  text: string;
  due: string | null;
  dueTime: string | null;
  /** YYYY-MM-DDTHH:MM */
  remind: string | null;
  /** Canonical rule: daily, weekly, monthly, yearly, weekdays or <N><d|w|m|y>. */
  repeat: string | null;
  /** What is written after `- [ ] `; empty when there is no task text. */
  line: string;
}

const DUE_WORDS = new Set(['due', 'deadline', 'vence', 'venc']);
/** Common words that only count as "due" when a date follows. */
const WEAK_DUE_WORDS = new Set(['para', 'by']);
const REMIND_WORDS = new Set(['remind', 'reminder', 'recordar', 'recuerda', 'recordatorio', 'avisa', 'avisar', 'avisame', 'recorda', 'recordam']);
const REPEAT_WORDS = new Set(['repeat', 'repeats', 'repite', 'repetir', 'repeteix']);
const EVERY_WORDS = new Set(['every', 'cada']);

const TODAY_WORDS = new Set(['today', 'hoy', 'avui']);
const TOMORROW_WORDS = new Set(['tomorrow', 'manana', 'dema']);
const IN_WORDS = new Set(['in', 'en', 'within', 'dentro']);
const ONE_WORDS = new Set(['a', 'an', 'one', 'un', 'una', 'uno']);
const NEXT_WORDS = new Set(['next', 'proximo', 'proxima', 'proper', 'propera']);
const SKIP_BEFORE_WEEKDAY = new Set(['on', 'this', 'el', 'este', 'aquest', ...NEXT_WORDS]);

type Unit = 'minute' | 'hour' | 'day' | 'week' | 'month' | 'year';
const UNITS: Record<string, Unit> = {};
const unit = (name: Unit, words: string) => { for (const word of words.split(' ')) UNITS[word] = name; };
unit('minute', 'min mins minute minutes minuto minutos minut minuts');
unit('hour', 'h hour hours hora horas hores');
unit('day', 'd day days dia dias dies');
unit('week', 'w week weeks semana semanas setmana setmanes');
unit('month', 'month months mes meses mesos');
unit('year', 'y year years ano anos any anys');

const WEEKDAYS: Record<string, number> = {};
[
  'sunday sun domingo diumenge',
  'monday mon lunes dilluns',
  'tuesday tue martes dimarts',
  'wednesday wed miercoles dimecres',
  'thursday thu jueves dijous',
  'friday fri viernes divendres',
  'saturday sat sabado dissabte',
].forEach((words, day) => { for (const word of words.split(' ')) WEEKDAYS[word] = day; });

const SIMPLE_RULES: Record<string, string> = {};
const rule = (name: string, words: string) => { for (const word of words.split(' ')) SIMPLE_RULES[word] = name; };
rule('daily', 'daily diario diaria diariamente diari');
rule('weekly', 'weekly semanal semanalmente setmanal');
rule('monthly', 'monthly mensual mensualmente');
rule('yearly', 'yearly annually anual anualmente');
rule('weekdays', 'weekdays weekday laborables laborable feiners');

/** Lowercase, without accents or the punctuation that trails a word. */
function normalize(token: string): string {
  return token.toLowerCase().normalize('NFD').replace(/[̀-ͯ]/g, '').replace(/[,;.]+$/, '');
}

const pad = (value: number) => String(value).padStart(2, '0');

function validDate(year: number, month: number, day: number): Date | null {
  const date = new Date(year, month - 1, day);
  return date.getFullYear() === year && date.getMonth() === month - 1 && date.getDate() === day ? date : null;
}

function addMonths(date: Date, months: number): Date {
  const first = new Date(date.getFullYear(), date.getMonth() + months, 1);
  const lastDay = new Date(first.getFullYear(), first.getMonth() + 1, 0).getDate();
  return new Date(first.getFullYear(), first.getMonth(), Math.min(date.getDate(), lastDay));
}

function count(token: string | undefined): number | null {
  if (!token) return null;
  if (ONE_WORDS.has(token)) return 1;
  return /^[1-9]\d{0,3}$/.test(token) ? Number(token) : null;
}

interface When { date?: string; time?: string; used: number }

function parseDate(words: string[], start: number, now: Date): When | null {
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate());
  const inDays = (days: number, used: number): When =>
    ({ date: formatLocalDate(new Date(today.getFullYear(), today.getMonth(), today.getDate() + days)), used });
  const word = words[start];
  if (!word) return null;

  let match = /^(\d{4})-(\d{1,2})-(\d{1,2})$/.exec(word);
  let exact = match ? validDate(+match[1], +match[2], +match[3]) : null;
  if (!match && (match = /^(\d{1,2})[-/.](\d{1,2})[-/.](\d{4})$/.exec(word))) exact = validDate(+match[3], +match[2], +match[1]);
  if (exact) return { date: formatLocalDate(exact), used: 1 };
  if (!match && (match = /^(\d{1,2})\/(\d{1,2})$/.exec(word))) {
    // Day/month without a year: the next time that day comes.
    let date = validDate(today.getFullYear(), +match[2], +match[1]);
    if (date && date < today) date = validDate(today.getFullYear() + 1, +match[2], +match[1]);
    return date ? { date: formatLocalDate(date), used: 1 } : null;
  }
  if (match) return null;

  if (TODAY_WORDS.has(word)) return inDays(0, 1);
  if (TOMORROW_WORDS.has(word)) return words[start + 1] === 'passat' ? inDays(2, 2) : inDays(1, 1);
  if ((word === 'pasado' || word === 'passat') && TOMORROW_WORDS.has(words[start + 1])) return inDays(2, 2);

  if (IN_WORDS.has(word)) {
    let at = start + 1;
    if (word === 'dentro' && words[at] === 'de') at += 1;
    let amount = count(words[at]);
    let unitName = UNITS[words[at + 1]];
    let used = at + 2 - start;
    // "in 2d", "en 3h"
    const compact = /^([1-9]\d{0,3})([a-z]+)$/.exec(words[at] ?? '');
    if (amount === null && compact && UNITS[compact[2]]) {
      amount = Number(compact[1]);
      unitName = UNITS[compact[2]];
      used = at + 1 - start;
    }
    if (amount === null || !unitName) return null;
    if (unitName === 'minute' || unitName === 'hour') {
      const then = new Date(now.getTime() + amount * (unitName === 'hour' ? 3_600_000 : 60_000));
      return { date: formatLocalDate(then), time: `${pad(then.getHours())}:${pad(then.getMinutes())}`, used };
    }
    if (unitName === 'day') return inDays(amount, used);
    if (unitName === 'week') return inDays(amount * 7, used);
    return { date: formatLocalDate(addMonths(today, unitName === 'month' ? amount : amount * 12)), used };
  }

  if (NEXT_WORDS.has(word) || word === 'la') {
    // "next week", "la próxima semana", "next month"
    const at = word === 'la' && NEXT_WORDS.has(words[start + 1]) ? start + 1 : start;
    const unitName = NEXT_WORDS.has(words[at]) ? UNITS[words[at + 1]] : undefined;
    if (unitName === 'week') return inDays(7, at + 2 - start);
    if (unitName === 'month') return { date: formatLocalDate(addMonths(today, 1)), used: at + 2 - start };
    if (unitName === 'year') return { date: formatLocalDate(addMonths(today, 12)), used: at + 2 - start };
  }

  // A weekday is the next one after today: "friday", "on friday", "el próximo viernes".
  let at = start;
  while (at < start + 2 && SKIP_BEFORE_WEEKDAY.has(words[at])) at += 1;
  const weekday = WEEKDAYS[words[at]];
  if (weekday !== undefined) return inDays(((weekday - today.getDay() + 7) % 7) || 7, at + 1 - start);
  return null;
}

function parseTime(words: string[], start: number): { time: string; used: number } | null {
  let at = start;
  if (words[at] === 'at' || words[at] === '@') at += 1;
  else if (words[at] === 'a' && ['las', 'la', 'les'].includes(words[at + 1])) at += 2;
  const word = words[at];
  if (!word) return null;
  let hours: number;
  let minutes = 0;
  let match = /^(\d{1,2})[:.h](\d{2})$/.exec(word);
  if (match) {
    hours = +match[1];
    minutes = +match[2];
  } else if ((match = /^(\d{1,2})(?::(\d{2}))?(am|pm)$/.exec(word))) {
    hours = +match[1];
    minutes = +(match[2] ?? 0);
    if (hours < 1 || hours > 12) return null;
    hours = (hours % 12) + (match[3] === 'pm' ? 12 : 0);
  } else if (at > start && /^\d{1,2}h?$/.test(word)) {
    // A bare hour only after "at" / "a las".
    hours = parseInt(word, 10);
  } else return null;
  if (hours > 23 || minutes > 59) return null;
  return { time: `${pad(hours)}:${pad(minutes)}`, used: at + 1 - start };
}

function parseWhen(words: string[], start: number, now: Date): When | null {
  const date = parseDate(words, start, now);
  const time = parseTime(words, start + (date?.used ?? 0));
  if (!date && !time) return null;
  return { date: date?.date, time: time?.time ?? date?.time, used: (date?.used ?? 0) + (time?.used ?? 0) };
}

function parseRule(words: string[], start: number): { rule: string; used: number } | null {
  const word = words[start];
  if (!word) return null;
  if (SIMPLE_RULES[word]) return { rule: SIMPLE_RULES[word], used: 1 };
  if (/^[1-9]\d{0,2}[dwmy]$/.test(word)) return { rule: word, used: 1 };
  if (!EVERY_WORDS.has(word)) return null;
  if (SIMPLE_RULES[words[start + 1]] === 'weekdays') return { rule: 'weekdays', used: 2 };
  const amount = /^[1-9]\d{0,2}$/.test(words[start + 1] ?? '') ? Number(words[start + 1]) : null;
  const unitName = UNITS[words[start + (amount === null ? 1 : 2)]];
  const letter = unitName === 'day' ? 'd' : unitName === 'week' ? 'w' : unitName === 'month' ? 'm' : unitName === 'year' ? 'y' : null;
  if (!letter) return null;
  const used = amount === null ? 2 : 3;
  if ((amount ?? 1) === 1) return { rule: { d: 'daily', w: 'weekly', m: 'monthly', y: 'yearly' }[letter]!, used };
  return { rule: `${amount}${letter}`, used };
}

/** `due:tomorrow` is read like `due tomorrow`; a finished `due:2026-12-01` token is left alone. */
function splitKeywordTokens(input: string): string[] {
  return input.trim().split(/\s+/).filter(Boolean).flatMap((token) => {
    const colon = token.indexOf(':');
    if (colon <= 0) return [token];
    const key = normalize(token.slice(0, colon));
    const rest = token.slice(colon + 1);
    const known = DUE_WORDS.has(key) || REMIND_WORDS.has(key) || REPEAT_WORDS.has(key);
    if (!known) return [token];
    if (!rest) return [token.slice(0, colon)];
    if (/^\d{4}-\d{2}-\d{2}(T\d{2}:\d{2})?$/.test(rest)) return [token];
    if (REPEAT_WORDS.has(key) && parseRule([normalize(rest)], 0)) return [token];
    return [token.slice(0, colon), rest];
  });
}

export function parseQuickTask(input: string, now: Date): QuickTask {
  const tokens = splitKeywordTokens(input);
  const words = tokens.map(normalize);
  const kept: string[] = [];
  let due: When | null = null;
  let remind: When | null = null;
  let repeat: string | null = null;

  for (let i = 0; i < tokens.length; ) {
    const word = words[i];
    if (!due && (DUE_WORDS.has(word) || WEAK_DUE_WORDS.has(word))) {
      const when = parseWhen(words, i + 1, now);
      if (when && (when.date || !WEAK_DUE_WORDS.has(word))) {
        due = when;
        i += 1 + when.used;
        continue;
      }
    }
    if (!remind && REMIND_WORDS.has(word)) {
      // "remind me", "avisa el"
      const skip = ['me', 'on', 'el'].includes(words[i + 1]) ? 1 : 0;
      const when = parseWhen(words, i + 1 + skip, now);
      if (when) {
        remind = when;
        i += 1 + skip + when.used;
        continue;
      }
    }
    if (!repeat && (REPEAT_WORDS.has(word) || EVERY_WORDS.has(word))) {
      const found = parseRule(words, REPEAT_WORDS.has(word) ? i + 1 : i);
      if (found) {
        repeat = found.rule;
        i += (REPEAT_WORDS.has(word) ? 1 : 0) + found.used;
        continue;
      }
    }
    kept.push(tokens[i]);
    i += 1;
  }

  const today = formatLocalDate(now);
  const dueDate = due ? (due.date ?? today) : null;
  const dueTime = due?.time ?? null;
  // A reminder with only a time is for the due day; with only a day, for the due time or 09:00.
  const remindAt = remind ? `${remind.date ?? dueDate ?? today}T${remind.time ?? dueTime ?? '09:00'}` : null;
  const text = kept.join(' ');
  const line = text
    ? [text, dueDate && `due:${dueDate}${dueTime ? `T${dueTime}` : ''}`, remindAt && `remind:${remindAt}`, repeat && `repeat:${repeat}`].filter(Boolean).join(' ')
    : '';
  return { text, due: dueDate, dueTime, remind: remindAt, repeat, line };
}
