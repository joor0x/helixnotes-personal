import assert from 'node:assert/strict';
import test from 'node:test';
import { buildAgenda, daysBetween } from './task-agenda.ts';

const today = '2026-11-26';
const task = (text, due, extra = {}) => ({ text, due, completed: false, ...extra });

test('overdue tasks are separated from today, oldest first', () => {
  const agenda = buildAgenda([
    task('today', today),
    task('late', '2026-11-21'),
    task('later', '2026-11-08'),
  ], today, '10:00');
  assert.deepEqual(agenda.overdue.map(t => t.text), ['later', 'late']);
  assert.deepEqual(agenda.today.map(t => t.text), ['today']);
});

test('a timed task of today becomes overdue once its time has passed', () => {
  const tasks = [task('morning', today, { due_time: '08:00' }), task('night', today, { due_time: '23:50' })];
  const agenda = buildAgenda(tasks, today, '10:00');
  assert.deepEqual(agenda.overdue.map(t => t.text), ['morning']);
  assert.deepEqual(agenda.today.map(t => t.text), ['night']);
});

test('upcoming tasks are grouped by day in date order, timed tasks first', () => {
  const agenda = buildAgenda([
    task('c', '2026-11-30'),
    task('b', '2026-11-28'),
    task('a-timed', '2026-11-30', { due_time: '09:00' }),
  ], today, '10:00');
  assert.deepEqual(agenda.upcoming.map(d => d.date), ['2026-11-28', '2026-11-30']);
  assert.deepEqual(agenda.upcoming[1].tasks.map(t => t.text), ['a-timed', 'c']);
});

test('tasks without a due date are unplanned', () => {
  const agenda = buildAgenda([task('someday', null)], today, '10:00');
  assert.deepEqual(agenda.unplanned.map(t => t.text), ['someday']);
});

test('completed tasks leave past days but stay in today and later, after open ones', () => {
  const agenda = buildAgenda([
    task('old done', '2026-11-01', { completed: true }),
    task('done today', today, { completed: true }),
    task('open today', today),
  ], today, '10:00');
  assert.deepEqual(agenda.overdue, []);
  assert.deepEqual(agenda.today.map(t => t.text), ['open today', 'done today']);
});

test('daysBetween counts calendar days across month and DST boundaries', () => {
  assert.equal(daysBetween(today, '2026-11-28'), 2);
  assert.equal(daysBetween(today, '2026-11-08'), -18);
  assert.equal(daysBetween('2026-03-28', '2026-03-30'), 2);
  assert.equal(daysBetween('2026-12-31', '2027-01-01'), 1);
});
