import * as vscode from 'vscode';
import type { Vault } from './vault.ts';

const t = vscode.l10n.t;

type FromWebview =
  | { type: 'ready' }
  | { type: 'toggle'; path: string; date: string }
  | { type: 'open'; path: string }
  | { type: 'create' }
  | { type: 'setFolder' };

/** The habit grid, shown in the side bar view and, on request, in an editor tab. */
export class HabitsUi implements vscode.WebviewViewProvider, vscode.Disposable {
  private readonly webviews = new Set<vscode.Webview>();
  private readonly disposables: vscode.Disposable[] = [];
  private panel: vscode.WebviewPanel | undefined;
  private timer: ReturnType<typeof setTimeout> | undefined;

  constructor(private readonly extensionUri: vscode.Uri, private readonly vault: Vault) {
    this.disposables.push(
      vault.onDidChangeFile(() => this.refreshSoon()),
      vscode.workspace.onDidChangeConfiguration((event) => {
        if (event.affectsConfiguration('helixnotes.habitsFolder', vault.root)) this.refreshSoon();
      }),
    );
  }

  dispose(): void {
    clearTimeout(this.timer);
    this.panel?.dispose();
    for (const disposable of this.disposables) disposable.dispose();
  }

  resolveWebviewView(view: vscode.WebviewView): void {
    this.attach(view.webview, view.onDidDispose, false);
    view.onDidChangeVisibility(() => {
      if (view.visible) void this.post(view.webview);
    });
  }

  openPanel(): void {
    if (this.panel) {
      this.panel.reveal();
      return;
    }
    const panel = vscode.window.createWebviewPanel('helixnotes.habitsPanel', t('Habits'), vscode.ViewColumn.Active, { retainContextWhenHidden: true });
    panel.iconPath = vscode.Uri.joinPath(this.extensionUri, 'media', 'icon.svg');
    this.panel = panel;
    this.attach(panel.webview, panel.onDidDispose, true);
    panel.onDidDispose(() => { this.panel = undefined; });
  }

  private attach(webview: vscode.Webview, onDidDispose: vscode.Event<void>, inEditor: boolean): void {
    const media = vscode.Uri.joinPath(this.extensionUri, 'media');
    webview.options = { enableScripts: true, localResourceRoots: [media] };
    webview.onDidReceiveMessage((message: FromWebview) => void this.receive(webview, message));
    onDidDispose(() => this.webviews.delete(webview));
    this.webviews.add(webview);
    const nonce = Array.from({ length: 32 }, () => Math.floor(Math.random() * 36).toString(36)).join('');
    const asset = (name: string) => webview.asWebviewUri(vscode.Uri.joinPath(media, name));
    webview.html = `<!DOCTYPE html>
<html lang="${vscode.env.language}">
<head>
<meta charset="UTF-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src ${webview.cspSource}; script-src 'nonce-${nonce}';">
<meta name="viewport" content="width=device-width, initial-scale=1.0">
<link rel="stylesheet" href="${asset('habits.css')}">
</head>
<body class="${inEditor ? 'in-editor' : ''}">
<div id="root"></div>
<script nonce="${nonce}" src="${asset('habits.js')}"></script>
</body>
</html>`;
  }

  private async receive(webview: vscode.Webview, message: FromWebview): Promise<void> {
    try {
      switch (message.type) {
        case 'ready':
          await this.post(webview);
          break;
        case 'toggle':
          await this.vault.toggleHabit(message.path, message.date);
          await this.refresh();
          break;
        case 'open':
          await vscode.window.showTextDocument(vscode.Uri.parse(message.path), { preview: true });
          break;
        case 'create':
          await vscode.commands.executeCommand('helixnotes.habits.new');
          break;
        case 'setFolder':
          await vscode.commands.executeCommand('helixnotes.habits.setFolder');
          break;
      }
    } catch (error) {
      void vscode.window.showErrorMessage(error instanceof Error ? error.message : String(error));
      await this.refresh();
    }
  }

  private refreshSoon(): void {
    if (this.webviews.size === 0) return;
    clearTimeout(this.timer);
    this.timer = setTimeout(() => void this.refresh(), 250);
  }

  async refresh(): Promise<void> {
    if (this.webviews.size === 0) return;
    const state = await this.state();
    for (const webview of this.webviews) void webview.postMessage(state);
  }

  private async post(webview: vscode.Webview): Promise<void> {
    void webview.postMessage(await this.state());
  }

  private async state() {
    const folder = await this.vault.habitsFolder();
    return {
      type: 'state',
      folder,
      habits: await this.vault.habits(),
      locale: vscode.env.language,
      strings: {
        today: t('Today'),
        earlier: t('Earlier days'),
        later: t('Later days'),
        newHabit: t('New habit'),
        streak: t('Streak'),
        noFolder: t('This vault has no habits folder yet. Each note in that folder is a habit.'),
        chooseFolder: t('Choose habits folder'),
        empty: folder ? t('No habits in “{0}” yet.', folder) : '',
      },
    };
  }
}
