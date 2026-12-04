/** SSH vaults live under this virtual root on every OS; the backend maps it to SFTP. */
export const SSH_MOUNT = '/__helix_ssh__/';

export interface SshTarget {
	user: string;
	host: string;
	port: number;
	path: string;
}

function posix(path: string): string {
	return path.replace(/\\/g, '/');
}

export function isSshPath(path: string | null | undefined): boolean {
	return !!path && posix(path).startsWith(SSH_MOUNT);
}

/** `user@host:port` and the folder on the server, from a vault or note path. */
export function parseSshPath(path: string): SshTarget | null {
	if (!isSshPath(path)) return null;
	const rest = posix(path).slice(SSH_MOUNT.length);
	const slash = rest.indexOf('/');
	const authority = slash < 0 ? rest : rest.slice(0, slash);
	const match = /^(.*)@(\[[^\]]+\]|[^:@]+):(\d+)$/.exec(authority);
	if (!match) return null;
	return { user: match[1], host: match[2], port: Number(match[3]), path: slash < 0 ? '/' : rest.slice(slash) || '/' };
}

/** `ssh://user@host:port/path`. The user and the default port are optional. */
export function buildSshUri(target: { user?: string; host: string; port?: number | null; path: string }): string {
	const user = target.user?.trim() ? `${encodeURIComponent(target.user.trim())}@` : '';
	const host = target.host.trim();
	const port = target.port && target.port !== 22 ? `:${target.port}` : '';
	const path = posix(target.path.trim());
	// `~/notes` and `notes` are relative to the home folder on the server.
	const absolute = path.startsWith('/') ? path : `/~/${path.replace(/^~\/?/, '')}`;
	return `ssh://${user}${host.includes(':') && !host.startsWith('[') ? `[${host}]` : host}${port}${absolute.split('/').map(encodeURIComponent).join('/').replace(/^\/%7E/, '/~')}`;
}

export function sshPathToUri(path: string): string | null {
	const target = parseSshPath(path);
	return target && buildSshUri(target);
}

/** A short label such as `user@host:/home/user/notes`. */
export function sshDisplayPath(path: string): string {
	const target = parseSshPath(path);
	if (!target) return path;
	return `${target.user}@${target.host}${target.port !== 22 ? `:${target.port}` : ''}:${target.path}`;
}

/** The connection a path belongs to, as the backend names it in status events. */
export function sshAuthority(path: string): string | null {
	const target = parseSshPath(path);
	return target && `${target.user}@${target.host}:${target.port}`;
}
