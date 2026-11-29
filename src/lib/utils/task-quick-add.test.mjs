import assert from 'node:assert/strict';
import test from 'node:test';
import { parseQuickTask } from './task-quick-add.ts';

// Sunday 29 November 2026, 10:15 local time.
const now = new Date(2026, 10, 29, 10, 15);
const line = (input) => parseQuickTask(input, now).line;

test('relative days after "due" become a due date', () => {
  const task = parseQuickTask('tarea due in 2 days', now);
  assert.equal(task.text, 'tarea');
  assert.equal(task.due, '2026-12-01');
  assert.equal(task.line, 'tarea due:2026-12-01');
});

test('explicit due and reminder dates are kept, the reminder with its time', () => {
  assert.equal(
    line('otra tarea due 2026-12-01 remind 2026-12-01 09:30'),
    'otra tarea due:2026-12-01 remind:2026-12-01T09:30',
  );
});

test('today, tomorrow and weekdays, in three languages', () => {
  assert.equal(line('a due today'), 'a due:2026-11-29');
  assert.equal(line('a due tomorrow'), 'a due:2026-11-30');
  assert.equal(line('a vence mañana'), 'a due:2026-11-30');
  assert.equal(line('a para pasado mañana'), 'a due:2026-12-01');
  assert.equal(line('a venç demà'), 'a due:2026-11-30');
  assert.equal(line('a due friday'), 'a due:2026-12-04');
  assert.equal(line('a para el próximo viernes'), 'a due:2026-12-04');
  // The weekday of today means next week.
  assert.equal(line('a due sunday'), 'a due:2026-12-06');
});

test('weeks, months and "next" units', () => {
  assert.equal(line('a due in a week'), 'a due:2026-12-06');
  assert.equal(line('a para dentro de 2 semanas'), 'a due:2026-12-13');
  assert.equal(line('a due in 3 months'), 'a due:2027-02-28');
  assert.equal(line('a due next week'), 'a due:2026-12-06');
  assert.equal(line('a due in 2d'), 'a due:2026-12-01');
});

test('day-first dates and day/month without a year', () => {
  assert.equal(line('a due 01-12-2026'), 'a due:2026-12-01');
  assert.equal(line('a due 1/12/2026'), 'a due:2026-12-01');
  assert.equal(line('a due 5/1'), 'a due:2027-01-05');
  assert.equal(line('a due 31/02/2027'), 'a due 31/02/2027');
});

test('times: with the date, alone, 12-hour and after "a las"', () => {
  assert.equal(line('a due tomorrow 18:30'), 'a due:2026-11-30T18:30');
  assert.equal(line('a due tomorrow at 9'), 'a due:2026-11-30T09:00');
  assert.equal(line('a para mañana a las 9'), 'a due:2026-11-30T09:00');
  assert.equal(line('a due 6pm'), 'a due:2026-11-29T18:00');
  assert.equal(line('a due 12am'), 'a due:2026-11-29T00:00');
  assert.equal(line('a due tomorrow 25:00'), 'a 25:00 due:2026-11-30');
});

test('a reminder borrows the missing half from the due date', () => {
  assert.equal(line('a due tomorrow 18:00 remind 17:30'), 'a due:2026-11-30T18:00 remind:2026-11-30T17:30');
  assert.equal(line('a due friday remind thursday'), 'a due:2026-12-04 remind:2026-12-03T09:00');
  assert.equal(line('a remind me in 2 hours'), 'a remind:2026-11-29T12:15');
  assert.equal(line('a avisa en 30 minutos'), 'a remind:2026-11-29T10:45');
});

test('repeat rules', () => {
  assert.equal(line('water plants every week'), 'water plants repeat:weekly');
  assert.equal(line('regar cada 2 días'), 'regar repeat:2d');
  assert.equal(line('a repeat monthly'), 'a repeat:monthly');
  assert.equal(line('a repeat every 3 weeks'), 'a repeat:3w');
  assert.equal(line('standup every weekday'), 'standup repeat:weekdays');
});

test('words that are not followed by a date stay in the text', () => {
  assert.equal(line('regalo para Meri'), 'regalo para Meri');
  assert.equal(line('pay what is due'), 'pay what is due');
  assert.equal(line('remind Anna about lunch'), 'remind Anna about lunch');
  assert.equal(line('cada oveja con su pareja'), 'cada oveja con su pareja');
});

test('finished tokens, tags and priority pass through; due:word is read as a phrase', () => {
  assert.equal(line('a due:2026-12-01 !high #casa'), 'a due:2026-12-01 !high #casa');
  assert.equal(line('a due:tomorrow'), 'a due:2026-11-30');
  assert.equal(line('a repeat:weekly'), 'a repeat:weekly');
});

test('a phrase without task text gives no line', () => {
  assert.equal(line('due tomorrow'), '');
  assert.equal(line('   '), '');
});
