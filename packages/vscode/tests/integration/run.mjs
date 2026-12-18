// Runs the extension inside a real VS Code / VSCodium against a throwaway vault.
// VSCODE_BIN is the editor's own binary, not its `bin/` launcher, which returns at once
// (default: /usr/share/codium/codium). On Linux without a display it uses xvfb-run.
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const extension = resolve(here, '../..');
const work = mkdtempSync(join(tmpdir(), 'helixnotes-vscode-'));
const vault = join(work, 'vault');
mkdirSync(join(vault, 'Habits'), { recursive: true });
mkdirSync(join(vault, '.hidden'), { recursive: true });
mkdirSync(join(vault, '.vscode'), { recursive: true });
writeFileSync(join(vault, '.vscode', 'settings.json'), JSON.stringify({ 'helixnotes.habitsFolder': 'Habits', 'helixnotes.tasksInbox': 'Tasks/Inbox' }));
writeFileSync(join(vault, 'Project.md'), '---\ntitle: Project\ntags: [work]\n---\n# Project\n\n- [ ] Review budget due:2020-01-06 repeat:weekly !high\n- [ ] Someday #idea\n- [x] Done already\n');
writeFileSync(join(vault, 'Checklist.md'), '---\nhide-tasks: true\n---\n- [ ] Keys\n');
writeFileSync(join(vault, '.hidden', 'Secret.md'), '- [ ] Hidden\n');
writeFileSync(join(vault, 'Habits', 'Run.md'), '---\ntitle: Run\nentries:\n- 2020-01-01\n---\nNotes about running.\n');

const editor = process.env.VSCODE_BIN || '/usr/share/codium/codium';
const args = [
  vault,
  `--extensionDevelopmentPath=${extension}`,
  `--extensionTestsPath=${join(here, 'suite.cjs')}`,
  `--user-data-dir=${join(work, 'user')}`,
  `--extensions-dir=${join(work, 'extensions')}`,
  '--disable-gpu',
  '--no-sandbox',
  '--disable-workspace-trust',
  '--skip-welcome',
  '--skip-release-notes',
];
// Inside an editor's own terminal this variable would make the binary run as plain Node.
const env = { ...process.env };
delete env.ELECTRON_RUN_AS_NODE;
const headless = process.platform === 'linux' && !process.env.DISPLAY && !process.env.WAYLAND_DISPLAY;
const result = headless
  ? spawnSync('xvfb-run', ['-a', editor, ...args], { stdio: 'inherit', env })
  : spawnSync(editor, args, { stdio: 'inherit', env });
rmSync(work, { recursive: true, force: true });
process.exit(result.status ?? 1);
