import test from 'node:test';
import assert from 'node:assert/strict';
import { parseNoteTasks, applyTaskDone, setPriorityOnLine, setTokenOnLine, appendTask, findTaskLine } from '../src/core/tasks.ts';
import { habitEntries, toggleHabitEntry, streak, newHabitNote } from '../src/core/habits.ts';
import { filenameToTitle, readNoteHead } from '../src/core/frontmatter.ts';

test('tasks are read with their tokens, tags and file line numbers', () => {
  const raw = '---\ntitle: Selected title\ntags: [work, Home]\n---\n# Title\n- [ ] \n- [x] Ship due:2026-09-30T14:30 !medium #home #área/sub- repeat:1w remind:2026-09-30T09:00\n* [ ] Plain\n';
  const { title, hidden, tasks } = parseNoteTasks(raw, '/v/n.md', 'n.md');
  assert.equal(title, 'Selected title');
  assert.equal(hidden, false);
  assert.equal(tasks.length, 2);
  assert.deepEqual(
    { ...tasks[0], rawLine: undefined },
    {
      notePath: '/v/n.md', noteTitle: 'Selected title', line: 6, rawLine: undefined, text: 'Ship #home #área/sub-',
      completed: true, due: '2026-09-30', due_time: '14:30', remind: '2026-09-30T09:00', repeat: 'weekly',
      tags: ['work', 'Home', 'área/sub'], priority: 'med',
    },
  );
  assert.equal(tasks[1].line, 7);
  assert.equal(tasks[1].text, 'Plain');
});

test('frontmatter: block lists, hide-tasks and filename titles', () => {
  const head = readNoteHead('---\ntags:\n  - a\n  - "b c"\nhide-tasks: yes\n---\nbody');
  assert.deepEqual(head.tags, ['a', 'b c']);
  assert.equal(head.hideTasks, true);
  assert.equal(parseNoteTasks('- [ ] x\n', '/v/my-note_name.md', 'my-note_name.md').title, 'my note name');
  assert.equal(filenameToTitle('Title - Subtitle.md'), 'Title - Subtitle');
});

test('completing a recurring task opens the next occurrence above it', () => {
  const now = new Date(2026, 11, 1, 10, 0);
  const lines = ['  - [ ] Review budget due:2026-11-30 repeat:weekly remind:2026-11-30T09:00', '- [ ] One-off'];
  const done = applyTaskDone(lines, 0, true, now);
  assert.deepEqual(done, [
    '  - [ ] Review budget due:2026-12-07 repeat:weekly remind:2026-12-07T09:00',
    '  - [x] Review budget due:2026-11-30 repeat:weekly remind:2026-11-30T09:00',
    '- [ ] One-off',
  ]);
  assert.deepEqual(applyTaskDone(done, 2, true, now), [done[0], done[1], '- [x] One-off']);
  assert.equal(applyTaskDone(done, 1, true, now), null);
  assert.equal(applyTaskDone(done, 1, false, now).length, 3);
  assert.deepEqual(applyTaskDone(['- [ ] Water repeat:daily'], 0, true, now), ['- [ ] Water repeat:daily due:2026-12-02', '- [x] Water repeat:daily']);
});

test('tokens and priority are replaced at the end of the line', () => {
  assert.equal(setPriorityOnLine('- [ ] a !low b', 'high'), '- [ ] a b !high');
  assert.equal(setPriorityOnLine('- [ ] a !high', null), '- [ ] a');
  assert.equal(setTokenOnLine('- [ ] a due:2026-01-01T10:00 b', 'due', '2026-02-02'), '- [ ] a b due:2026-02-02');
  assert.equal(setTokenOnLine('- [ ] a repeat:2W', 'repeat', null), '- [ ] a');
  assert.equal(findTaskLine(['x', '- [ ] a'], 0, '- [ ] a'), 1);
});

test('a task is appended as the last line, after the frontmatter', () => {
  assert.equal(appendTask('\n', 'buy milk'), '- [ ] buy milk\n');
  assert.equal(appendTask('# Inbox\n\n- [x] old\n\n', 'new  one\nmore'), '# Inbox\n\n- [x] old\n- [ ] new one more\n');
  assert.equal(appendTask('---\ntitle: Inbox\n---\n\n', 'a'), '---\ntitle: Inbox\n---\n- [ ] a\n');
  assert.throws(() => appendTask('', '  '));
});

test('habit entries are read sorted and toggled without touching the rest', () => {
  assert.deepEqual(habitEntries('---\ntitle: Run\nentries: [2026-11-26, 2026-11-24, nope, 2026-11-24]\n---\nbody\n'), ['2026-11-24', '2026-11-26']);
  assert.deepEqual(habitEntries('---\ntitle: Run\n---\nentries: [2026-11-24]\n'), []);
  assert.deepEqual(habitEntries('no frontmatter'), []);

  const raw = '---\ntitle: Run\nentries:\n- 2026-11-24\nlang: es\n---\n# Run\n\nbody\n';
  const added = toggleHabitEntry(raw, '2026-11-20');
  assert.equal(added.done, true);
  assert.equal(added.raw, '---\ntitle: Run\nentries:\n- 2026-11-20\n- 2026-11-24\nlang: es\n---\n# Run\n\nbody\n');
  const removed = toggleHabitEntry(added.raw, '2026-11-20');
  assert.deepEqual([removed.done, removed.raw], [false, raw]);

  assert.equal(toggleHabitEntry('Hola\n', '2026-11-26').raw, '---\nentries:\n- 2026-11-26\n---\nHola\n');
  assert.equal(toggleHabitEntry('---\ntitle: Run\n---\nx', '2026-11-26').raw, '---\ntitle: Run\nentries:\n- 2026-11-26\n---\nx');
  assert.equal(toggleHabitEntry('---\nentries: [2026-11-26]\n---\n', '2026-11-26').raw, '---\nentries: []\n---\n');
  assert.equal(toggleHabitEntry(newHabitNote('Leer: 20 min'), '2026-11-26').raw, '---\ntitle: "Leer: 20 min"\nentries:\n- 2026-11-26\n---\n');
  assert.throws(() => toggleHabitEntry('Hola\n', '2026-13-01'));
});

test('a streak counts back from today, or from yesterday while today is open', () => {
  assert.equal(streak(['2026-11-24', '2026-11-25', '2026-11-26'], '2026-11-26'), 3);
  assert.equal(streak(['2026-11-24', '2026-11-25'], '2026-11-26'), 2);
  assert.equal(streak(['2026-11-23'], '2026-11-26'), 0);
});
