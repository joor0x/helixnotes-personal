import { writable } from 'svelte/store';
import { listen } from '@tauri-apps/api/event';
import { sshConnectionStatuses } from '$lib/api';
import type { SshConnectionStatus } from '$lib/types';

/** Connection state by `user@host:port`. */
export const sshConnections = writable<Record<string, SshConnectionStatus>>({});

let started = false;

/** Follows the backend's connection events. Safe to call from every window. */
export function watchSshConnections() {
	if (started) return;
	started = true;
	void listen<SshConnectionStatus>('ssh-connection-status', (event) => {
		sshConnections.update((all) => ({ ...all, [event.payload.authority]: event.payload }));
	});
	sshConnectionStatuses()
		.then((statuses) => sshConnections.update((all) => ({ ...Object.fromEntries(statuses.map((status) => [status.authority, status])), ...all })))
		.catch(() => {});
}
