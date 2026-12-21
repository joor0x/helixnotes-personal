/**
 * Svelte action for a popup placed with `position: absolute` next to its anchor (the
 * positioned parent). Where the popup would be cut off by the window or by a scrolling or
 * clipping ancestor, such as a narrow side pane, it is moved sideways to fit and opened
 * above the anchor when there is no room below.
 */
export function keepInView(node: HTMLElement) {
	const margin = 4;
	let left = margin;
	let top = margin;
	let right = window.innerWidth - margin;
	let bottom = window.innerHeight - margin;
	for (let el = node.parentElement; el; el = el.parentElement) {
		const style = getComputedStyle(el);
		const box = el.getBoundingClientRect();
		if (style.overflowX !== 'visible') {
			left = Math.max(left, box.left + el.clientLeft + margin);
			right = Math.min(right, box.left + el.clientLeft + el.clientWidth - margin);
		}
		if (style.overflowY !== 'visible') {
			top = Math.max(top, box.top + el.clientTop + margin);
			bottom = Math.min(bottom, box.top + el.clientTop + el.clientHeight - margin);
		}
	}

	const rect = node.getBoundingClientRect();
	let dx = 0;
	if (rect.right > right) dx = right - rect.right;
	if (rect.left + dx < left) dx = left - rect.left;

	let dy = 0;
	if (rect.bottom > bottom) {
		const anchor = node.offsetParent?.getBoundingClientRect();
		const gap = anchor ? Math.max(0, rect.top - anchor.bottom) : 0;
		if (anchor && anchor.top - gap - rect.height >= top) {
			node.style.top = 'auto';
			node.style.bottom = '100%';
			node.style.marginTop = '0';
			node.style.marginBottom = `${gap}px`;
		} else {
			// No room above either: cover the anchor rather than be cut off.
			dy = Math.max(bottom - rect.bottom, top - rect.top);
		}
	}
	if (dx || dy) node.style.transform = `translate(${Math.round(dx)}px, ${Math.round(dy)}px)`;
}
