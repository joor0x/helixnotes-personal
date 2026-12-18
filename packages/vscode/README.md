# HelixNotes Tasks & Habits for VS Code / VSCodium

The HelixNotes task agenda, quick add and habit tracker, for a notes vault opened as a
folder in VS Code or VSCodium. It reads and writes the same plain Markdown as the app, so
both can be used on the same vault.

## Tasks

A task is a Markdown checkbox in any note, with the tokens HelixNotes uses:

```markdown
- [ ] Review budget due:2026-12-21T09:00 remind:2026-12-21T08:45 repeat:weekly !high #work
```

The **Tasks** view (HelixNotes icon in the activity bar) groups them as an agenda: overdue,
today, each later day and tasks without a date. It can also group by note, show completed
tasks and filter by tag. The badge and the status bar count what is due today and overdue.

- Tick the checkbox to complete a task. A recurring task opens its next occurrence above.
- Click a task to open its note on that line.
- The calendar and flag buttons (or the context menu) set the due date, reminder, repeat
  rule and priority. Dates can be typed: `friday`, `in 3 days`, `mañana a las 9`, `24/12`.
- Notes with `hide-tasks: true` in their frontmatter, and hidden folders, are left out.

**Add Task to Inbox** (`+` in the view, or `Ctrl+Alt+Shift+T`) is the quick add: write a
phrase such as `call mum due tomorrow at 9 every week !high` and the line that will be
written is shown as you type. The box stays open to add several tasks; Esc closes it.
Tasks go to the vault's inbox note. **Add Task to Current Note** appends to the open note,
and `Ctrl+Alt+Enter` checks or unchecks the task under the cursor.

## Habits

Each note in the habits folder is a habit, and its `entries` frontmatter lists the days it
was done (the format of Obsidian's Habit Tracker 21). The **Habits** view shows the grid:
click a cell to mark or unmark a day, click a name to open the note. It can also be opened
as an editor tab, and **Mark Habits Done Today** ticks today's habits from a list.

## Settings

| Setting | Meaning |
| --- | --- |
| `helixnotes.tasksInbox` | Inbox note, relative to the vault. Empty: the one chosen in the HelixNotes app for this vault, else `Inbox.md`. |
| `helixnotes.habitsFolder` | Habits folder, relative to the vault. Empty: the one chosen in the HelixNotes app. |
| `helixnotes.exclude` | Folders whose notes are left out of the task list. |

The vault is the first folder of the workspace. To use the extension only there, disable
it globally and choose *Enable (Workspace)* with the vault open.

Reminder notifications are not sent by the extension; `remind:` tokens are written for the
HelixNotes app.

## Build and install

```sh
pnpm install
pnpm --filter helixnotes-vscode package          # writes packages/vscode/helixnotes-vscode.vsix
codium --install-extension packages/vscode/helixnotes-vscode.vsix   # or: code --install-extension …
```

`pnpm --filter helixnotes-vscode test` runs the unit tests and `test:integration` runs the
extension inside a real editor against a throwaway vault. The date, recurrence and agenda
rules are the app's own modules from `src/lib/utils`, bundled into the extension.
