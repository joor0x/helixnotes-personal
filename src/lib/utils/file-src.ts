import { convertFileSrc } from '@tauri-apps/api/core';
import { isSshPath } from './ssh';

/** A URL the webview can load: local files through `asset`, SSH vault files through `ssh-asset`. */
export function fileSrc(path: string): string {
	return isSshPath(path) ? convertFileSrc(path.replace(/\\/g, '/'), 'ssh-asset') : convertFileSrc(path);
}
