import { test, expect } from '@playwright/test';

let errors: string[];
test.beforeEach(async ({ page }) => { errors = []; page.on('pageerror', (error) => errors.push(error.message)); });
test.afterEach(() => { expect(errors).toEqual([]); });

const platforms = [
	{ name: 'desktop', viewport: { width: 1100, height: 800 }, flags: null },
	{ name: 'narrow pane', viewport: { width: 300, height: 800 }, flags: null },
	{ name: 'Android', viewport: { width: 390, height: 800 }, flags: { mobile: true, android: true, ios: false } },
	{ name: 'iOS', viewport: { width: 390, height: 800 }, flags: { mobile: true, android: false, ios: true } },
];

for (const platform of platforms) {
	test(`agenda groups tasks by day on ${platform.name}`, async ({ page }, testInfo) => {
		await page.setViewportSize(platform.viewport);
		if (platform.flags) await page.addInitScript((flags) => Object.assign(window, { __HELIX_PLATFORM__: flags }), platform.flags);
		await page.goto('/?fixture=tasks');

		await expect(page.getByRole('button', { name: 'Agenda' })).toBeVisible();
		await expect(page.getByRole('button', { name: 'Calendar' })).toHaveCount(platform.flags?.android ? 0 : 1);

		const stats = page.locator('.ag-stat-num');
		await expect(stats).toHaveText(['1', '2', '1']);

		// Today holds the overdue tasks (oldest first) and then today's; later days follow in order.
		const days = page.locator('.ag-day');
		await expect(days).toHaveCount(4);
		await expect(days.nth(0).locator('.ag-text')).toHaveText(['Renew passport', '08:00 Pack the backpack', 'Water the plants']);
		await expect(days.nth(1).locator('.ag-text')).toHaveText(['Call the dentist']);
		await expect(days.nth(2).locator('.ag-text')).toHaveText(['Book the trip']);
		await expect(days.nth(3).locator('.ag-text')).toHaveText(['Someday maybe']);
		await expect(days.nth(0).locator('.ag-due').first()).toHaveText('18 days ago');
		await expect(days.nth(1).locator('.ag-due')).toHaveText('in 2 days');

		// A counter narrows the agenda to its group and gives everything back on a second press.
		const stat = (name: string) => page.locator('.ag-stat', { hasText: name });
		await stat('Overdue').click();
		await expect(page.locator('.ag-text')).toHaveText(['Renew passport', '08:00 Pack the backpack']);
		await stat('To do').click();
		await expect(page.locator('.ag-text')).toHaveText(['Water the plants']);
		await stat('Unplanned').click();
		await expect(page.locator('.ag-text')).toHaveText(['Someday maybe']);
		await expect(stat('Unplanned')).toHaveAttribute('aria-pressed', 'true');
		await stat('Unplanned').click();
		await expect(days).toHaveCount(4);

		// Nothing may spill out of the pane sideways at any width.
		const overflow = await page.evaluate(() => { const pane = document.querySelector('.agenda-pane')!; return pane.scrollWidth - pane.clientWidth; });
		expect(overflow).toBeLessThanOrEqual(0);
		await page.screenshot({ path: testInfo.outputPath(`agenda-${platform.name.replace(' ', '-')}.png`) });

		await days.nth(0).getByRole('button', { name: 'Toggle done' }).first().click();
		expect(await page.evaluate(() => (window as any).tasksAgendaFixture.toggled())).toEqual(['Renew passport']);
		await expect(stats).toHaveText(['1', '1', '1']);

		// Quick add: the phrase is replaced by tokens, shown before sending, and the task lands in its day.
		const dayAfterTomorrow = await page.evaluate(() => (window as any).tasksAgendaFixture.day(2));
		const input = page.getByRole('textbox', { name: 'Add task' });
		await expect(page.getByRole('button', { name: 'Add task' })).toBeDisabled();
		await input.fill('Buy stamps due in 2 days');
		await expect(page.locator('.ag-add-preview')).toHaveText(`Buy stamps due:${dayAfterTomorrow}`);
		await page.screenshot({ path: testInfo.outputPath(`agenda-add-${platform.name.replace(' ', '-')}.png`) });
		await input.press('Enter');
		expect(await page.evaluate(() => (window as any).tasksAgendaFixture.added())).toEqual([`Buy stamps due:${dayAfterTomorrow}`]);
		await expect(input).toHaveValue('');
		await expect(days.nth(1).locator('.ag-text')).toHaveText(['Buy stamps', 'Call the dentist']);

		// The inbox note can be changed and set back to the default.
		await page.getByRole('button', { name: 'Inbox note' }).click();
		await page.getByRole('combobox', { name: 'Inbox note' }).fill('Tasks/Later');
		await page.screenshot({ path: testInfo.outputPath(`agenda-inbox-${platform.name.replace(' ', '-')}.png`) });
		await page.getByRole('button', { name: 'Save' }).click();
		await expect(page.getByRole('button', { name: 'Inbox note' })).toHaveText('Tasks/Later');
		expect(await page.evaluate(() => (window as any).tasksAgendaFixture.inbox())).toBe('Tasks/Later.md');
		await page.getByRole('button', { name: 'Inbox note' }).click();
		await page.getByRole('button', { name: 'Use default (Inbox)' }).click();
		await expect(page.getByRole('button', { name: 'Inbox note' })).toHaveText('Inbox');
		const overflowAfter = await page.evaluate(() => { const pane = document.querySelector('.agenda-pane')!; return pane.scrollWidth - pane.clientWidth; });
		expect(overflowAfter).toBeLessThanOrEqual(0);
	});
}

test('list menus stay inside a narrow pane', async ({ page }) => {
	await page.setViewportSize({ width: 300, height: 700 });
	await page.goto('/?fixture=tasks');
	await page.getByRole('button', { name: 'List', exact: true }).click();
	const inPane = async (selector: string) => {
		const box = (await page.locator(selector).boundingBox())!;
		expect(box.x).toBeGreaterThanOrEqual(0);
		expect(box.y).toBeGreaterThanOrEqual(0);
		expect(box.x + box.width).toBeLessThanOrEqual(300);
		expect(box.y + box.height).toBeLessThanOrEqual(700);
	};

	// "!" sets the priority; the date is behind the "due" chip.
	const row = page.locator('.task-row', { hasText: 'Someday maybe' });
	await row.getByRole('button', { name: 'Set priority' }).click();
	await inPane('.prio-menu');
	await page.getByRole('button', { name: 'Close menu' }).click({ position: { x: 5, y: 5 } });

	// The last row has no room below or to the right for the calendar.
	await row.getByRole('button', { name: 'Set due date' }).click();
	await inPane('.due-menu');
	await row.locator('.date-select .field').click();
	await inPane('.calendar');
	// Focusing a day must not scroll the list sideways.
	expect(await page.evaluate(() => document.querySelector('.tasks-view')!.scrollLeft + document.querySelector('.tasks-list')!.scrollLeft)).toBe(0);
	await page.locator('.calendar .today-btn').click();
	await expect(page.locator('.calendar')).toHaveCount(0);
	await expect(row.getByRole('button', { name: 'Save' })).toBeEnabled();
});
