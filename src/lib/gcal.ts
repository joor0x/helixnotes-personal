import { invoke } from '@tauri-apps/api/core';

/** State of the Google Calendar bridge. It never carries the client secret or a token. */
export interface GcalStatus {
	client_id: string;
	has_secret: boolean;
	connected: boolean;
	enabled: boolean;
	/** The vault whose tasks are published. */
	vault: string | null;
	/** Only tasks with this tag are published; empty publishes every task with a due date. */
	tag: string;
	import: boolean;
	published: number;
	last_sync: string | null;
	last_error: string | null;
}

export const getGcalStatus = () => invoke<GcalStatus>('gcal_status');
/** `clientSecret: null` keeps the stored secret. Turning it on binds the bridge to the open vault. */
export const setGcalSettings = (settings: { clientId: string; clientSecret: string | null; tag: string; import: boolean; enabled: boolean }) =>
	invoke<GcalStatus>('gcal_set_settings', settings);
/** Opens the system browser and resolves once the user has answered the Google consent screen. */
export const connectGcal = () => invoke<GcalStatus>('gcal_connect');
export const disconnectGcal = () => invoke<GcalStatus>('gcal_disconnect');
export const syncGcalNow = () => invoke<GcalStatus>('gcal_sync_now');
