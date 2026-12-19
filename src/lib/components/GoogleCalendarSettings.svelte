<script lang="ts">
	import { onDestroy } from 'svelte';
	import { t, locale } from '$lib/i18n';
	import { connectGcal, disconnectGcal, getGcalStatus, setGcalSettings, syncGcalNow, type GcalStatus } from '$lib/gcal';
	const group = $props.id();
	let status = $state<GcalStatus | null>(null);
	let clientId = $state(''), clientSecret = $state(''), tag = $state('');
	let loading = $state(true), pending = $state<'' | 'save' | 'connect' | 'sync'>(''), error = $state('');
	let disposed = false;
	const busy = $derived(loading || pending !== '');
	const hasCredentials = $derived(!!clientId.trim() && (!!clientSecret.trim() || !!status?.has_secret));
	onDestroy(() => { disposed = true; });

	function show(value: GcalStatus) {
		if (disposed) return;
		status = value; clientId = value.client_id; clientSecret = ''; tag = value.tag;
	}
	void getGcalStatus().then(show).catch(cause => { if (!disposed) error = String(cause); }).finally(() => { if (!disposed) loading = false; });

	/** Run one backend action, then show its result. Returns whether it worked. */
	async function act(kind: 'save' | 'connect' | 'sync', action: () => Promise<GcalStatus>): Promise<boolean> {
		pending = kind; error = '';
		try { show(await action()); return true; }
		catch (cause) {
			if (!disposed) error = String(cause);
			// A failed step may still have changed what is stored (a revoked sign-in, for example).
			await getGcalStatus().then(value => { if (!disposed) status = value; }).catch(() => {});
			return false;
		}
		finally { if (!disposed) pending = ''; }
	}
	const save = (changes: { enabled?: boolean; import?: boolean } = {}) => setGcalSettings({
		clientId, clientSecret: clientSecret.trim() || null, tag,
		import: changes.import ?? status?.import ?? true,
		enabled: changes.enabled ?? status?.enabled ?? false
	});
	async function connect() {
		if (busy || !hasCredentials) return;
		if (await act('save', () => save({ enabled: false }))) await act('connect', connectGcal);
	}
	async function toggleEnabled() {
		if (busy || !status?.connected) return;
		const enabled = !status.enabled;
		if (await act('save', () => save({ enabled })) && enabled) await act('sync', syncGcalNow);
	}
	async function toggleImport() {
		if (busy || !status) return;
		await act('save', () => save({ import: !status!.import }));
	}
	async function saveTag() {
		if (busy || !status || tag.trim().replace(/^#/, '') === status.tag) return;
		if (await act('save', () => save()) && status.enabled) await act('sync', syncGcalNow);
	}
</script>

<section class="gcal-settings" aria-busy={busy}>
	<h3>{$t('gcal.title')}</h3>
	<p class="intro">{$t('gcal.description')}</p>
	<ol><li>{$t('gcal.stepClient')}</li><li>{$t('gcal.stepConnect')}</li><li>{$t('gcal.stepEnable')}</li></ol>

	<div class="field">
		<label for={`${group}-id`}>{$t('gcal.clientId')}</label>
		<input id={`${group}-id`} type="text" autocomplete="off" spellcheck="false" bind:value={clientId} disabled={busy || status?.connected} />
	</div>
	<div class="field">
		<label for={`${group}-secret`}>{$t('gcal.clientSecret')}</label>
		<input id={`${group}-secret`} type="password" autocomplete="off" bind:value={clientSecret} placeholder={status?.has_secret ? $t('gcal.secretSaved') : ''} disabled={busy || status?.connected} />
	</div>
	<div class="actions">
		{#if status?.connected}
			<span class="state" role="status">{$t('gcal.connected')}</span>
			<button type="button" disabled={busy} onclick={() => act('save', disconnectGcal)}>{$t('gcal.disconnect')}</button>
		{:else}
			<button type="button" disabled={busy || !hasCredentials} onclick={connect}>{$t('gcal.connect')}</button>
			{#if pending === 'connect'}<span class="state" role="status">{$t('gcal.waitingForBrowser')}</span>{/if}
		{/if}
	</div>

	<div class="row">
		<span class="row-text">
			<label for={`${group}-enabled`}>{$t('gcal.publish')}</label>
			<span class="hint">{$t('gcal.publishHint', { calendar: 'HelixNotes' })}</span>
		</span>
		<button id={`${group}-enabled`} aria-label={$t('gcal.publish')} class="switch" class:on={status?.enabled} type="button" role="switch" aria-checked={status?.enabled ?? false} disabled={busy || !status?.connected} onclick={toggleEnabled}><span></span></button>
	</div>
	{#if status?.enabled && status.vault}<p class="hint">{$t('gcal.vault')} <code>{status.vault}</code></p>{/if}
	<div class="field">
		<label for={`${group}-tag`}>{$t('gcal.tag')}</label>
		<input id={`${group}-tag`} type="text" autocomplete="off" spellcheck="false" bind:value={tag} disabled={busy || !status} onblur={saveTag} onkeydown={event => { if (event.key === 'Enter') void saveTag(); }} />
		<span class="hint">{$t('gcal.tagHint')}</span>
	</div>
	<div class="row">
		<span class="row-text">
			<label for={`${group}-import`}>{$t('gcal.import')}</label>
			<span class="hint">{$t('gcal.importHint', { calendar: 'HelixNotes Inbox' })}</span>
		</span>
		<button id={`${group}-import`} aria-label={$t('gcal.import')} class="switch" class:on={status?.import} type="button" role="switch" aria-checked={status?.import ?? false} disabled={busy || !status} onclick={toggleImport}><span></span></button>
	</div>

	<div class="actions">
		<button type="button" disabled={busy || !status?.enabled} onclick={() => act('sync', syncGcalNow)}>{$t('gcal.syncNow')}</button>
		{#if pending === 'sync'}<span class="state" role="status">{$t('gcal.syncing')}</span>
		{:else if status?.last_sync}<span class="state">{$t('gcal.lastSync', { time: new Date(status.last_sync).toLocaleString($locale), count: status.published })}</span>{/if}
	</div>
	{#if error || status?.last_error}<p class="error" role="alert">{$t('gcal.failed', { error: error || status?.last_error || '' })}</p>{/if}
	<p class="privacy">{$t('gcal.privacy')}</p>
</section>

<style>
	.gcal-settings { width: 100%; min-width: 0; color: var(--text-primary); }
	h3 { margin: 0 0 10px; font-size: 14px; font-weight: 600; }
	p, li, .hint, .state { font-size: 12px; line-height: 1.55; color: var(--text-secondary); }
	p { margin: 6px 0; }
	ol { padding-inline-start: 20px; margin-block: 12px 18px; }
	li + li { margin-top: 6px; }
	.field { display: flex; flex-direction: column; gap: 5px; max-width: 460px; margin-block: 12px; }
	label { font-size: 12px; font-weight: 500; }
	input { box-sizing: border-box; width: 100%; padding: 8px 10px; border: 1px solid var(--border-color); border-radius: 7px; background: var(--bg-secondary); color: var(--text-primary); font: inherit; font-size: 12px; }
	.actions { display: flex; flex-wrap: wrap; gap: 12px; align-items: center; margin-block: 14px 18px; }
	.actions button { border: 1px solid var(--border-color); border-radius: 7px; padding: 9px 12px; background: var(--bg-secondary); color: var(--text-primary); font: inherit; font-size: 12px; cursor: pointer; }
	.row { display: flex; gap: 16px; align-items: center; justify-content: space-between; padding-block: 12px; border-top: 1px solid var(--border-color); }
	.row-text { display: flex; flex-direction: column; gap: 3px; min-width: 0; }
	.row-text label { font-size: 13px; font-weight: 400; }
	.switch { position: relative; width: 38px; height: 22px; flex-shrink: 0; border: 0; border-radius: 11px; background: var(--border-color); cursor: pointer; }
	.switch > span { position: absolute; left: 3px; top: 3px; width: 16px; height: 16px; border-radius: 50%; background: white; }
	.switch.on { background: var(--accent); }
	.switch.on > span { left: 19px; }
	code { font-family: var(--font-mono, monospace); font-size: 11px; overflow-wrap: anywhere; }
	button:disabled, input:disabled { opacity: .55; cursor: default; }
	button:focus-visible, input:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
	.privacy { padding-top: 12px; border-top: 1px solid var(--border-color); }
	.error { color: var(--text-danger, #ef4444); overflow-wrap: anywhere; }
	@media (pointer: coarse) { .actions button, input { min-height: 44px; } }
</style>
