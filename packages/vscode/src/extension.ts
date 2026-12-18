import * as vscode from 'vscode';
import { formatLocalDate } from '../../../src/lib/utils/time.ts';
import type { Task } from './core/tasks.ts';
import { Vault, normalizeRelative } from './vault.ts';
import { TasksProvider, type Grouping, type Node } from './tasksView.ts';
import { HabitsUi } from './habitsView.ts';
import { pickDue, pickPriority, pickRemind, pickRepeat, quickAdd } from './pickers.ts';

const t = vscode.l10n.t;

function report(error: unknown): void {
  void vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
}

/** What `activate` hands to other extensions and to the integration tests. */
export interface HelixNotesApi {
  vault: Vault;
  tasks: TasksProvider;
}

export function activate(context: vscode.ExtensionContext): HelixNotesApi | undefined {
  const folder = vscode.workspace.workspaceFolders?.[0];
  if (!folder) return undefined;

  const vault = new Vault(folder.uri);
  const provider = new TasksProvider(vault);
  provider.grouping = context.workspaceState.get<Grouping>('grouping', 'day');
  provider.showCompleted = context.workspaceState.get<boolean>('showCompleted', false);
  const habits = new HabitsUi(context.extensionUri, vault);

  const tree = vscode.window.createTreeView('helixnotes.tasks', { treeDataProvider: provider, showCollapseAll: true, manageCheckboxStateManually: true });
  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 20);
  status.command = 'helixnotes.tasks.focus';

  const setContext = () => {
    void vscode.commands.executeCommand('setContext', 'helixnotes.grouping', provider.grouping);
    void vscode.commands.executeCommand('setContext', 'helixnotes.showCompleted', provider.showCompleted);
  };
  const updateSummary = () => {
    tree.description = provider.tag ? `#${provider.tag}` : undefined;
    if (!vault.loaded) return;
    const { overdue, today } = provider.counts();
    tree.badge = overdue + today > 0
      ? { value: overdue + today, tooltip: t('{0} due today, {1} overdue', today, overdue) }
      : undefined;
    status.text = overdue > 0 ? `$(checklist) ${today}  $(warning) ${overdue}` : `$(checklist) ${today}`;
    status.tooltip = t('HelixNotes tasks: {0} due today, {1} overdue', today, overdue);
    status.show();
  };
  const refresh = () => {
    provider.refresh();
    updateSummary();
  };
  setContext();

  // Minutes pass and midnight comes: tasks become overdue and "today" moves on.
  let clock = '';
  const ticker = setInterval(() => {
    if (!vault.loaded) return;
    const { overdue, today } = provider.counts();
    const now = `${formatLocalDate(new Date())}|${overdue}|${today}`;
    if (now !== clock) {
      clock = now;
      refresh();
    }
  }, 30_000);

  const taskOf = (node: Node | undefined): Task | undefined => (node?.kind === 'task' ? node.task : undefined);
  const openTask = async (task: Task) => {
    const uri = vscode.Uri.parse(task.notePath);
    const document = await vscode.workspace.openTextDocument(uri);
    // The note may have changed since the list was read.
    const line = document.lineCount > task.line && document.lineAt(task.line).text === task.rawLine
      ? task.line
      : Math.max(0, document.getText().split(/\r?\n/).indexOf(task.rawLine));
    const end = document.lineAt(line).range.end;
    await vscode.window.showTextDocument(document, { selection: new vscode.Range(end, end), preview: true });
  };
  const withTask = (action: (task: Task) => Promise<unknown>) => async (node?: Node) => {
    const task = taskOf(node ?? tree.selection[0]);
    if (!task) return;
    try {
      await action(task);
    } catch (error) {
      report(error);
      refresh();
    }
  };
  const setGrouping = (grouping: Grouping) => {
    provider.grouping = grouping;
    void context.workspaceState.update('grouping', grouping);
    setContext();
    refresh();
  };
  const setShowCompleted = (show: boolean) => {
    provider.showCompleted = show;
    void context.workspaceState.update('showCompleted', show);
    setContext();
    refresh();
  };
  const addTo = (title: string, target: () => Promise<vscode.Uri>) => quickAdd({
    title,
    add: async (line) => {
      const uri = await target();
      await vault.appendTask(uri, line);
      vscode.window.setStatusBarMessage(`$(check) ${t('Task added to {0}', vault.relative(uri) ?? uri.fsPath)}`, 4000);
    },
  });

  context.subscriptions.push(
    vault,
    habits,
    tree,
    status,
    { dispose: () => clearInterval(ticker) },
    vault.onDidChangeTasks(refresh),
    vscode.window.registerWebviewViewProvider('helixnotes.habits', habits, { webviewOptions: { retainContextWhenHidden: true } }),
    tree.onDidChangeCheckboxState(async (event) => {
      for (const [node, state] of event.items) {
        const task = taskOf(node);
        if (!task) continue;
        try {
          await vault.setDone(task, state === vscode.TreeItemCheckboxState.Checked);
        } catch (error) {
          report(error);
        }
      }
      refresh();
    }),

    vscode.commands.registerCommand('helixnotes.addTask', async () => {
      const inbox = await vault.inboxPath();
      addTo(t('New task in {0}', inbox), () => vault.ensureInbox());
    }),
    vscode.commands.registerCommand('helixnotes.addTaskToNote', () => {
      const document = vscode.window.activeTextEditor?.document;
      if (!document || document.languageId !== 'markdown') {
        void vscode.window.showInformationMessage(t('Open a Markdown note to add a task to it.'));
        return;
      }
      addTo(t('New task in {0}', vault.relative(document.uri) ?? document.fileName), async () => document.uri);
    }),
    vscode.commands.registerCommand('helixnotes.toggleTaskAtCursor', async () => {
      const editor = vscode.window.activeTextEditor;
      if (!editor) return;
      try {
        await vault.toggleLine(editor.document.uri, editor.selection.active.line);
      } catch (error) {
        report(error);
      }
    }),
    vscode.commands.registerCommand('helixnotes.openInbox', async () => {
      try {
        await vscode.window.showTextDocument(await vault.ensureInbox());
      } catch (error) {
        report(error);
      }
    }),
    vscode.commands.registerCommand('helixnotes.refresh', async () => {
      await vault.rescan();
      await habits.refresh();
    }),
    vscode.commands.registerCommand('helixnotes.showCompleted', () => setShowCompleted(true)),
    vscode.commands.registerCommand('helixnotes.hideCompleted', () => setShowCompleted(false)),
    vscode.commands.registerCommand('helixnotes.groupByNote', () => setGrouping('note')),
    vscode.commands.registerCommand('helixnotes.groupByDay', () => setGrouping('day')),
    vscode.commands.registerCommand('helixnotes.filterByTag', async () => {
      await vault.load();
      const all = { label: t('All tasks'), tag: '' };
      const items = [all, ...provider.tags().map((tag) => ({ label: `#${tag}`, tag }))];
      const chosen = await vscode.window.showQuickPick(items, { title: t('Filter tasks by tag'), placeHolder: provider.tag ? `#${provider.tag}` : undefined });
      if (!chosen) return;
      provider.tag = chosen.tag;
      refresh();
    }),

    vscode.commands.registerCommand('helixnotes.task.open', withTask(openTask)),
    vscode.commands.registerCommand('helixnotes.task.toggle', withTask((task) => vault.setDone(task, !task.completed))),
    vscode.commands.registerCommand('helixnotes.task.setDue', withTask(async (task) => {
      const due = await pickDue(task);
      if (due !== undefined) await vault.setToken(task, 'due', due);
    })),
    vscode.commands.registerCommand('helixnotes.task.setRemind', withTask(async (task) => {
      const remind = await pickRemind(task);
      if (remind !== undefined) await vault.setToken(task, 'remind', remind);
    })),
    vscode.commands.registerCommand('helixnotes.task.setRepeat', withTask(async (task) => {
      const repeat = await pickRepeat(task);
      if (repeat !== undefined) await vault.setToken(task, 'repeat', repeat);
    })),
    vscode.commands.registerCommand('helixnotes.task.setPriority', withTask(async (task) => {
      const priority = await pickPriority(task);
      if (priority !== undefined) await vault.setPriority(task, priority);
    })),

    vscode.commands.registerCommand('helixnotes.habits.openPanel', () => habits.openPanel()),
    vscode.commands.registerCommand('helixnotes.habits.setFolder', async () => {
      const current = await vault.habitsFolder();
      const picked = await vscode.window.showOpenDialog({
        title: t('Choose the habits folder of this vault'),
        defaultUri: current ? vault.uriOf(current) : vault.root,
        canSelectFolders: true,
        canSelectFiles: false,
        canSelectMany: false,
        openLabel: t('Use as habits folder'),
      });
      if (!picked?.[0]) return false;
      const relative = normalizeRelative(vault.relative(picked[0]) ?? '');
      if (!relative) {
        void vscode.window.showWarningMessage(t('The habits folder must be a visible folder inside the vault.'));
        return false;
      }
      await vault.setHabitsFolder(relative);
      await habits.refresh();
      return true;
    }),
    vscode.commands.registerCommand('helixnotes.habits.new', async () => {
      try {
        if (!(await vault.habitsFolder()) && !(await vscode.commands.executeCommand<boolean>('helixnotes.habits.setFolder'))) return;
        const title = (await vscode.window.showInputBox({ title: t('New habit'), placeHolder: t('Read 20 minutes') }))?.trim();
        if (!title) return;
        await vault.createHabit(title);
        await habits.refresh();
      } catch (error) {
        report(error);
      }
    }),
    vscode.commands.registerCommand('helixnotes.habits.checkToday', async () => {
      try {
        const list = await vault.habits();
        if (list.length === 0) {
          void vscode.window.showInformationMessage(t('This vault has no habits yet.'));
          return;
        }
        const today = formatLocalDate(new Date());
        const items = list.map((habit) => ({ label: habit.title, picked: habit.entries.includes(today), habit }));
        const chosen = await vscode.window.showQuickPick(items, { title: t('Habits done today'), canPickMany: true });
        if (!chosen) return;
        const done = new Set(chosen.map((item) => item.habit.path));
        for (const item of items) {
          if (item.picked !== done.has(item.habit.path)) await vault.toggleHabit(item.habit.path, today);
        }
        await habits.refresh();
      } catch (error) {
        report(error);
      }
    }),
  );

  // In a folder that is a HelixNotes vault the counters are ready without opening the view;
  // any other folder is only read once the tasks view or a command asks for it.
  void vault.isConfigured().then((configured) => {
    if (configured) void vault.load();
  });
  return { vault, tasks: provider };
}

export function deactivate(): void {}
