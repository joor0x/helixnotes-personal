// Loaded by the editor (--extensionTestsPath): drives the extension through its API and
// commands, and checks what ends up in the notes.
const assert = require('node:assert/strict');
const vscode = require('vscode');

const read = async (uri) => new TextDecoder().decode(await vscode.workspace.fs.readFile(uri));
const settle = (ms = 300) => new Promise((resolve) => setTimeout(resolve, ms));

exports.run = async function run() {
  const root = vscode.workspace.workspaceFolders[0].uri;
  const at = (...parts) => vscode.Uri.joinPath(root, ...parts);
  const { vault, tasks } = await vscode.extensions.getExtension('helixnotes.helixnotes-vscode').activate();
  const step = (name) => console.log(`ok - ${name}`);

  // The agenda: hidden notes and hidden folders stay out, completed tasks are filtered.
  let groups = await tasks.getChildren();
  assert.deepEqual(groups.map((group) => group.id), ['overdue', 'today', 'unplanned']);
  assert.deepEqual(groups[0].tasks.map((task) => task.text), ['Review budget']);
  assert.deepEqual(groups[2].tasks.map((task) => task.text), ['Someday #idea']);
  const item = tasks.getTreeItem({ kind: 'task', task: groups[0].tasks[0] });
  assert.equal(item.checkboxState, vscode.TreeItemCheckboxState.Unchecked);
  assert.match(String(item.description), /Project$/);
  assert.deepEqual(tasks.counts(), { overdue: 1, today: 0 });
  assert.deepEqual(tasks.tags(), ['idea', 'work']);
  step('agenda groups');

  // Completing a recurring task in a closed note writes the next occurrence above it.
  await vault.setDone(groups[0].tasks[0], true);
  let project = await read(at('Project.md'));
  assert.match(project, /- \[ \] Review budget due:\d{4}-\d{2}-\d{2} repeat:weekly !high\n- \[x\] Review budget due:2020-01-06 repeat:weekly !high\n/);
  assert.ok(!project.includes('due:2020-01-13'), 'the next occurrence is not born overdue');
  await settle();
  groups = await tasks.getChildren();
  assert.ok(!groups.some((group) => group.id === 'overdue'));
  step('recurring task completed on disk');

  // Editing through an open editor: due date and priority, saved because it was clean.
  const document = await vscode.workspace.openTextDocument(at('Project.md'));
  await vscode.window.showTextDocument(document);
  const someday = vault.tasks().find((task) => task.text.startsWith('Someday'));
  await vault.setToken(someday, 'due', '2099-05-01');
  await settle();
  await vault.setPriority(vault.tasks().find((task) => task.text.startsWith('Someday')), 'low');
  assert.equal(document.isDirty, false);
  project = await read(at('Project.md'));
  assert.ok(project.includes('- [ ] Someday #idea due:2099-05-01 !low\n'));
  step('tokens edited in an open editor');

  // The cursor command toggles the line under the cursor; unsaved work is not saved for the user.
  const editor = vscode.window.activeTextEditor;
  await editor.edit((edit) => edit.insert(new vscode.Position(document.lineCount, 0), '- [ ] Typed and unsaved\n'));
  assert.equal(document.isDirty, true);
  const line = document.getText().split('\n').indexOf('- [ ] Typed and unsaved');
  editor.selection = new vscode.Selection(line, 0, line, 0);
  await vscode.commands.executeCommand('helixnotes.toggleTaskAtCursor');
  assert.equal(document.lineAt(line).text, '- [x] Typed and unsaved');
  assert.equal(document.isDirty, true);
  await document.save();
  step('toggle at cursor keeps unsaved changes unsaved');

  // Quick add goes to the configured inbox, created with its folder.
  const inbox = await vault.ensureInbox();
  assert.equal(vault.relative(inbox), 'Tasks/Inbox.md');
  await vault.appendTask(inbox, 'buy milk due:2099-01-01');
  await vault.appendTask(inbox, 'second');
  assert.equal(await read(inbox), '- [ ] buy milk due:2099-01-01\n- [ ] second\n');
  await settle();
  tasks.grouping = 'note';
  assert.deepEqual((await tasks.getChildren()).map((group) => group.label), ['Inbox', 'Project']);
  tasks.grouping = 'day';
  step('inbox quick add');

  // Habits: listed from the folder, toggled in the frontmatter only.
  let habits = await vault.habits();
  assert.deepEqual(habits.map((habit) => [habit.title, habit.entries]), [['Run', ['2020-01-01']]]);
  await vault.toggleHabit(habits[0].path, '2020-01-02');
  assert.equal(await read(at('Habits', 'Run.md')), '---\ntitle: Run\nentries:\n- 2020-01-01\n- 2020-01-02\n---\nNotes about running.\n');
  await vault.toggleHabit(habits[0].path, '2020-01-01');
  const created = await vault.createHabit('Read: 20 min');
  assert.equal(vault.relative(created), 'Habits/Read- 20 min.md');
  habits = await vault.habits();
  assert.deepEqual(habits.map((habit) => [habit.title, habit.entries]), [['Read: 20 min', []], ['Run', ['2020-01-02']]]);
  step('habits');

  // The views and the editor tab open without errors.
  await vscode.commands.executeCommand('helixnotes.tasks.focus');
  await vscode.commands.executeCommand('helixnotes.habits.focus');
  await vscode.commands.executeCommand('helixnotes.habits.openPanel');
  await vscode.commands.executeCommand('helixnotes.groupByNote');
  await vscode.commands.executeCommand('helixnotes.showCompleted');
  await settle(800);
  assert.equal(tasks.visibleTasks().some((task) => task.completed), true);
  step('views open');
};
