import * as vscode from 'vscode';
import * as os from 'node:os';
import * as path from 'node:path';
import { readFile } from 'node:fs/promises';
import { parseNoteTasks, splitLines, findTaskLine, applyTaskDone, setPriorityOnLine, setTokenOnLine, appendTask, type NoteTasks, type Task } from './core/tasks.ts';
import { habitEntries, toggleHabitEntry, newHabitNote, type Habit } from './core/habits.ts';
import { filenameToTitle, readNoteHead } from './core/frontmatter.ts';

const DEFAULT_INBOX = 'Inbox.md';
const decoder = new TextDecoder();
const encoder = new TextEncoder();

/** What the HelixNotes desktop app has configured for a vault, when it knows the folder. */
interface AppVaultConfig {
  tasks_inbox?: string | null;
  habits_folder?: string | null;
}

function appConfigDir(): string {
  if (process.platform === 'win32') return path.join(process.env.APPDATA ?? path.join(os.homedir(), 'AppData', 'Roaming'), 'helixnotes');
  if (process.platform === 'darwin') return path.join(os.homedir(), 'Library', 'Application Support', 'helixnotes');
  return path.join(process.env.XDG_CONFIG_HOME || path.join(os.homedir(), '.config'), 'helixnotes');
}

/** A vault-relative path with forward slashes; null when it leaves the vault or is hidden. */
export function normalizeRelative(value: string): string | null {
  const parts = value.trim().replace(/\\/g, '/').split('/').filter((part) => part && part !== '.');
  if (parts.length === 0 || parts.some((part) => part === '..' || part.startsWith('.'))) return null;
  return parts.join('/');
}

export class Vault implements vscode.Disposable {
  private readonly notes = new Map<string, NoteTasks>();
  private readonly disposables: vscode.Disposable[] = [];
  private readonly tasksChanged = new vscode.EventEmitter<void>();
  private readonly fileChanged = new vscode.EventEmitter<vscode.Uri>();
  private loading: Promise<void> | null = null;
  private writes: Promise<unknown> = Promise.resolve();
  private notifyTimer: ReturnType<typeof setTimeout> | undefined;
  private readonly docTimers = new Map<string, ReturnType<typeof setTimeout>>();

  /** Fires after the task list changed. */
  readonly onDidChangeTasks = this.tasksChanged.event;
  /** Fires for every Markdown file of the vault that changed, on disk or in an editor. */
  readonly onDidChangeFile = this.fileChanged.event;

  constructor(readonly root: vscode.Uri) {
    const watcher = vscode.workspace.createFileSystemWatcher(new vscode.RelativePattern(root, '**/*.md'));
    const changed = (uri: vscode.Uri) => void this.reload(uri);
    this.disposables.push(
      watcher,
      watcher.onDidCreate(changed),
      watcher.onDidChange(changed),
      watcher.onDidDelete(changed),
      vscode.workspace.onDidChangeTextDocument((event) => {
        if (event.contentChanges.length === 0 || !this.includes(event.document.uri)) return;
        // Typing: wait for a pause before reading the note again.
        const key = event.document.uri.toString();
        clearTimeout(this.docTimers.get(key));
        this.docTimers.set(key, setTimeout(() => {
          this.docTimers.delete(key);
          void this.reload(event.document.uri);
        }, 400));
      }),
      vscode.workspace.onDidCloseTextDocument((document) => {
        if (this.includes(document.uri)) void this.reload(document.uri);
      }),
      vscode.workspace.onDidChangeConfiguration((event) => {
        if (event.affectsConfiguration('helixnotes.exclude', root)) void this.rescan();
      }),
      this.tasksChanged,
      this.fileChanged,
    );
  }

  dispose(): void {
    clearTimeout(this.notifyTimer);
    for (const timer of this.docTimers.values()) clearTimeout(timer);
    for (const disposable of this.disposables) disposable.dispose();
  }

  get name(): string {
    return path.posix.basename(this.root.path);
  }

  private config(): vscode.WorkspaceConfiguration {
    return vscode.workspace.getConfiguration('helixnotes', this.root);
  }

  /** Path of `uri` inside the vault, with forward slashes; null when it is outside. */
  relative(uri: vscode.Uri): string | null {
    const base = this.root.path.replace(/\/$/, '');
    if (uri.scheme !== this.root.scheme || uri.authority !== this.root.authority || !uri.path.startsWith(`${base}/`)) return null;
    return uri.path.slice(base.length + 1);
  }

  uriOf(relative: string): vscode.Uri {
    return vscode.Uri.joinPath(this.root, ...relative.split('/'));
  }

  /** A Markdown note of the vault that is not hidden or excluded. */
  includes(uri: vscode.Uri): boolean {
    const relative = this.relative(uri);
    if (!relative || !relative.toLowerCase().endsWith('.md')) return false;
    if (relative.split('/').some((part) => part.startsWith('.'))) return false;
    const excluded = (this.config().get<string[]>('exclude') ?? []).map(normalizeRelative).filter((folder): folder is string => !!folder);
    return !excluded.some((folder) => relative === folder || relative.startsWith(`${folder}/`));
  }

  private openDocument(uri: vscode.Uri): vscode.TextDocument | undefined {
    const key = uri.toString();
    return vscode.workspace.textDocuments.find((document) => document.uri.toString() === key);
  }

  /** The note as the user sees it: the open editor's text when there is one, else the file. */
  async readText(uri: vscode.Uri): Promise<string> {
    return this.openDocument(uri)?.getText() ?? decoder.decode(await vscode.workspace.fs.readFile(uri));
  }

  private async exists(uri: vscode.Uri): Promise<boolean> {
    try {
      await vscode.workspace.fs.stat(uri);
      return true;
    } catch {
      return false;
    }
  }

  // ── Tasks ──

  /** Read every note once; later changes arrive through the watcher. */
  load(): Promise<void> {
    this.loading ??= this.scan();
    return this.loading;
  }

  get loaded(): boolean {
    return this.loading !== null;
  }

  async rescan(): Promise<void> {
    this.loading = this.scan();
    await this.loading;
  }

  private async scan(): Promise<void> {
    const found = await vscode.workspace.findFiles(new vscode.RelativePattern(this.root, '**/*.md'), new vscode.RelativePattern(this.root, '**/.*/**'));
    const uris = found.filter((uri) => this.includes(uri));
    const notes = new Map<string, NoteTasks>();
    for (let start = 0; start < uris.length; start += 48) {
      await Promise.all(uris.slice(start, start + 48).map(async (uri) => {
        const parsed = await this.parse(uri);
        if (parsed) notes.set(uri.toString(), parsed);
      }));
    }
    this.notes.clear();
    for (const [key, note] of notes) this.notes.set(key, note);
    this.notify();
  }

  private async parse(uri: vscode.Uri): Promise<NoteTasks | null> {
    try {
      const note = parseNoteTasks(await this.readText(uri), uri.toString(), path.posix.basename(uri.path));
      return note.tasks.length > 0 ? note : null;
    } catch {
      return null;
    }
  }

  private async reload(uri: vscode.Uri): Promise<void> {
    if (!this.includes(uri)) return;
    this.fileChanged.fire(uri);
    if (!this.loaded) return;
    await this.loading;
    const key = uri.toString();
    const before = this.notes.get(key);
    const after = await this.parse(uri);
    if (!before && !after) return;
    if (after) this.notes.set(key, after);
    else this.notes.delete(key);
    this.notify();
  }

  private notify(): void {
    clearTimeout(this.notifyTimer);
    this.notifyTimer = setTimeout(() => this.tasksChanged.fire(), 60);
  }

  /** Tasks of every note that does not hide them. */
  tasks(): Task[] {
    const tasks: Task[] = [];
    for (const note of this.notes.values()) if (!note.hidden) tasks.push(...note.tasks);
    return tasks;
  }

  /**
   * Rewrite a note. An open editor is edited in place (and saved, unless the user had
   * unsaved changes of their own); a closed note is written to disk. False when nothing changed.
   */
  edit(uri: vscode.Uri, change: (text: string) => string | null): Promise<boolean> {
    const run = async (): Promise<boolean> => {
      const document = this.openDocument(uri);
      if (!document) {
        const before = decoder.decode(await vscode.workspace.fs.readFile(uri));
        const after = change(before);
        if (after === null || after === before) return false;
        await vscode.workspace.fs.writeFile(uri, encoder.encode(after));
      } else {
        const before = document.getText();
        const after = change(before);
        if (after === null || after === before) return false;
        // Replace only what differs, so cursors and folds elsewhere stay put.
        let start = 0;
        const shortest = Math.min(before.length, after.length);
        while (start < shortest && before[start] === after[start]) start += 1;
        let endBefore = before.length;
        let endAfter = after.length;
        while (endBefore > start && endAfter > start && before[endBefore - 1] === after[endAfter - 1]) {
          endBefore -= 1;
          endAfter -= 1;
        }
        const wasDirty = document.isDirty;
        const edit = new vscode.WorkspaceEdit();
        edit.replace(uri, new vscode.Range(document.positionAt(start), document.positionAt(endBefore)), after.slice(start, endAfter));
        if (!(await vscode.workspace.applyEdit(edit))) throw new Error(vscode.l10n.t('The note could not be edited'));
        if (!wasDirty) await document.save();
      }
      await this.reload(uri);
      return true;
    };
    const result = this.writes.then(run, run);
    this.writes = result.catch(() => undefined);
    return result;
  }

  private editTaskLine(task: Task, change: (lines: string[], index: number) => string[] | null): Promise<boolean> {
    return this.edit(vscode.Uri.parse(task.notePath), (text) => {
      const { lines, eol } = splitLines(text);
      const index = findTaskLine(lines, task.line, task.rawLine);
      if (index < 0) throw new Error(vscode.l10n.t('Task line not found (the note changed)'));
      return change(lines, index)?.join(eol) ?? null;
    });
  }

  private replaceTaskLine(task: Task, change: (line: string) => string): Promise<boolean> {
    return this.editTaskLine(task, (lines, index) => {
      const updated = change(lines[index]);
      if (updated === lines[index]) return null;
      const result = [...lines];
      result[index] = updated;
      return result;
    });
  }

  setDone(task: Task, done: boolean): Promise<boolean> {
    return this.editTaskLine(task, (lines, index) => applyTaskDone(lines, index, done, new Date()));
  }

  setPriority(task: Task, priority: Task['priority']): Promise<boolean> {
    return this.replaceTaskLine(task, (line) => setPriorityOnLine(line, priority));
  }

  setToken(task: Task, key: 'due' | 'remind' | 'repeat', value: string | null): Promise<boolean> {
    return this.replaceTaskLine(task, (line) => setTokenOnLine(line, key, value));
  }

  /** Check or uncheck the task on a line of an open note. False when the line is no task. */
  toggleLine(uri: vscode.Uri, line: number): Promise<boolean> {
    return this.edit(uri, (text) => {
      const { lines, eol } = splitLines(text);
      const open = /^\s*[-*]\s\[ \]/.test(lines[line] ?? '');
      const done = /^\s*[-*]\s\[[xX]\]/.test(lines[line] ?? '');
      if (!open && !done) return null;
      return applyTaskDone(lines, line, open, new Date())?.join(eol) ?? null;
    });
  }

  appendTask(uri: vscode.Uri, text: string): Promise<boolean> {
    return this.edit(uri, (raw) => appendTask(raw, text));
  }

  // ── Settings shared with the desktop app ──

  private async appConfig(): Promise<AppVaultConfig | null> {
    if (this.root.scheme !== 'file') return null;
    try {
      const config = JSON.parse(await readFile(path.join(appConfigDir(), 'config.json'), 'utf8'));
      const here = path.resolve(this.root.fsPath);
      const vaults: Array<AppVaultConfig & { path?: string }> = Array.isArray(config?.vaults) ? config.vaults : [];
      return vaults.find((vault) => typeof vault.path === 'string' && path.resolve(vault.path) === here) ?? null;
    } catch {
      return null;
    }
  }

  /** True when the folder is a vault the HelixNotes app knows, or the extension is set up for it. */
  async isConfigured(): Promise<boolean> {
    const config = this.config();
    if (config.get<string>('tasksInbox') || config.get<string>('habitsFolder')) return true;
    return (await this.appConfig()) !== null || this.exists(vscode.Uri.joinPath(this.root, '.helixnotes'));
  }

  /** The task inbox note, vault-relative: the setting, else the app's choice, else `Inbox.md`. */
  async inboxPath(): Promise<string> {
    const setting = this.config().get<string>('tasksInbox')?.trim() || (await this.appConfig())?.tasks_inbox || DEFAULT_INBOX;
    const relative = normalizeRelative(setting) ?? DEFAULT_INBOX;
    return relative.toLowerCase().endsWith('.md') ? relative : `${relative}.md`;
  }

  /** The inbox note, created (with its folder) the first time it is needed. */
  async ensureInbox(): Promise<vscode.Uri> {
    const uri = this.uriOf(await this.inboxPath());
    if (!(await this.exists(uri))) {
      await vscode.workspace.fs.createDirectory(vscode.Uri.joinPath(uri, '..'));
      await vscode.workspace.fs.writeFile(uri, new Uint8Array());
    }
    return uri;
  }

  // ── Habits ──

  /** The habits folder, vault-relative; null when habits are not set up for this vault. */
  async habitsFolder(): Promise<string | null> {
    const setting = this.config().get<string>('habitsFolder')?.trim() || (await this.appConfig())?.habits_folder || '';
    return normalizeRelative(setting);
  }

  async setHabitsFolder(relative: string): Promise<void> {
    await this.config().update('habitsFolder', relative, vscode.ConfigurationTarget.WorkspaceFolder);
  }

  /** Every Markdown note directly inside the habits folder, by title. */
  async habits(): Promise<Habit[]> {
    const folder = await this.habitsFolder();
    if (!folder) return [];
    const dir = this.uriOf(folder);
    let entries: [string, vscode.FileType][];
    try {
      entries = await vscode.workspace.fs.readDirectory(dir);
    } catch {
      return [];
    }
    const notes = entries.filter(([name, type]) => (type & vscode.FileType.File) !== 0 && !name.startsWith('.') && name.toLowerCase().endsWith('.md'));
    const habits = await Promise.all(notes.map(async ([name]): Promise<Habit | null> => {
      const uri = vscode.Uri.joinPath(dir, name);
      try {
        const raw = await this.readText(uri);
        return { path: uri.toString(), title: readNoteHead(raw).title ?? filenameToTitle(name), entries: habitEntries(raw) };
      } catch {
        return null;
      }
    }));
    return habits
      .filter((habit): habit is Habit => habit !== null)
      .sort((a, b) => a.title.toLowerCase().localeCompare(b.title.toLowerCase()) || a.path.localeCompare(b.path));
  }

  toggleHabit(habitPath: string, date: string): Promise<boolean> {
    return this.edit(vscode.Uri.parse(habitPath), (raw) => toggleHabitEntry(raw, date).raw);
  }

  /** A new habit note in the habits folder. Null when the vault has no habits folder. */
  async createHabit(title: string): Promise<vscode.Uri | null> {
    const folder = await this.habitsFolder();
    if (!folder) return null;
    const dir = this.uriOf(folder);
    await vscode.workspace.fs.createDirectory(dir);
    const stem = title.replace(/[\\/:*?"<>|\x00-\x1f]/g, '-').replace(/^\.+/, '').trim() || 'Habit';
    let uri = vscode.Uri.joinPath(dir, `${stem}.md`);
    for (let counter = 1; await this.exists(uri); counter += 1) uri = vscode.Uri.joinPath(dir, `${stem} ${counter}.md`);
    await vscode.workspace.fs.writeFile(uri, encoder.encode(newHabitNote(title)));
    this.fileChanged.fire(uri);
    return uri;
  }
}
