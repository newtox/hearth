export type Place = 'before' | 'after' | 'inside';

export interface SortOptions {
  id: string;
  group: string;
  label: string;
  enabled?: boolean;
  place: (dragId: string, targetId: string, ratio: number) => Place | null;
  drop: (dragId: string, targetId: string, place: Place) => void;
}

const MARKS = ['drop-before', 'drop-after', 'drop-inside'];

/**
 * Svelte action that makes list items sortable by dragging, with mouse or touch.
 * Items of the same `group` are drop targets. `place` decides from the pointer's position
 * (0 top to 1 bottom) whether the item goes before, after or inside the target, `drop` applies it.
 * On touch, dragging starts after a long press, and a long press without moving opens the context menu.
 */
export function sortable(node: HTMLElement, initial: SortOptions) {
  let opts = initial;
  let start: { x: number; y: number; id: number; touch: boolean } | null = null;
  let dragging = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let ghost: HTMLElement | null = null;
  let target: { el: HTMLElement; id: string; place: Place } | null = null;
  let moved = false;

  /** Writes the item's group and ID to the element, so other items can find it as a drop target. */
  function mark() {
    node.dataset.sortGroup = opts.group;
    node.dataset.sortId = opts.id;
    if (opts.enabled === false) delete node.dataset.sortLive;
    else node.dataset.sortLive = '';
  }
  mark();

  function clearMark() {
    target?.el.classList.remove(...MARKS);
    target = null;
  }

  /** Starts the drag and shows the ghost label next to the pointer. */
  function begin() {
    dragging = true;
    node.classList.add('dragging');
    document.body.classList.add('sorting');
    ghost = document.createElement('div');
    ghost.className = 'drag-ghost';
    ghost.textContent = opts.label;
    if (start?.touch) ghost.style.opacity = '0';
    document.body.append(ghost);
  }

  /** Scrolls the list while the pointer is near its top or bottom edge. */
  function scrollNear(y: number) {
    const box = node.closest('.scroll') as HTMLElement | null;
    if (!box) return;
    const r = box.getBoundingClientRect();
    if (y < r.top + 36) box.scrollTop -= 10;
    else if (y > r.bottom - 36) box.scrollTop += 10;
  }

  /**
   * Follows the pointer: starts the drag after a few pixels, moves the ghost and marks the drop target.
   * On touch, moving before the long press is over cancels, so the list can still be scrolled.
   */
  function move(e: PointerEvent) {
    if (!start || e.pointerId !== start.id) return;
    const dist = Math.hypot(e.clientX - start.x, e.clientY - start.y);
    if (!dragging) {
      if (start.touch) {
        if (dist > 8) cancel();
        return;
      }
      if (dist < 5) return;
      begin();
    }
    e.preventDefault();
    if (dist > 10 && !moved) {
      moved = true;
      ghost!.style.opacity = '';
    }
    ghost!.style.transform = `translate(${e.clientX + 12}px, ${e.clientY + 8}px)`;
    scrollNear(e.clientY);
    const el = (document.elementFromPoint(e.clientX, e.clientY) as HTMLElement | null)?.closest(`[data-sort-group="${opts.group}"]`) as HTMLElement | null;
    const id = el?.dataset.sortId;
    let place: Place | null = null;
    if (el && id) {
      const r = el.getBoundingClientRect();
      place = opts.place(opts.id, id, (e.clientY - r.top) / r.height);
    }
    if (target && (target.el !== el || target.place !== place)) clearMark();
    if (el && id && place) {
      target = { el, id, place };
      el.classList.add(`drop-${place}`);
    }
  }

  /** Stops the page from scrolling while an item is dragged on touch. */
  function stopTouch(e: TouchEvent) {
    if (dragging) e.preventDefault();
  }

  /** Removes the listeners and the ghost after a drag ended or was cancelled. */
  function finish() {
    if (timer) clearTimeout(timer);
    timer = null;
    window.removeEventListener('pointermove', move);
    window.removeEventListener('pointerup', up);
    window.removeEventListener('pointercancel', cancel);
    window.removeEventListener('touchmove', stopTouch);
    ghost?.remove();
    ghost = null;
    node.classList.remove('dragging');
    document.body.classList.remove('sorting');
    start = null;
  }

  function cancel() {
    clearMark();
    dragging = false;
    finish();
  }

  /** Drops the item on the marked target. A long press without moving opens the context menu instead. */
  function up(e: PointerEvent) {
    if (!start || e.pointerId !== start.id) return;
    if (start.touch && dragging && !moved) {
      const at = { x: start.x, y: start.y };
      cancel();
      swallowClick();
      node.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: at.x, clientY: at.y }));
      return;
    }
    const done = dragging ? target : null;
    const was = dragging;
    clearMark();
    finish();
    dragging = false;
    if (was) swallowClick();
    if (done) opts.drop(opts.id, done.id, done.place);
  }

  /** Swallows the click that follows a drag, so the item isn't opened as well. */
  function swallowClick() {
    const swallow = (ev: Event) => {
      ev.stopPropagation();
      ev.preventDefault();
    };
    node.addEventListener('click', swallow, { capture: true, once: true });
    setTimeout(() => node.removeEventListener('click', swallow, { capture: true }), 0);
  }

  /** Prepares a drag on pointer down. Inputs and `[data-no-drag]` elements don't start one. */
  function down(e: PointerEvent) {
    if (opts.enabled === false || e.button !== 0 || start) return;
    if ((e.target as HTMLElement).closest('input, textarea, select, [data-no-drag]')) return;
    start = { x: e.clientX, y: e.clientY, id: e.pointerId, touch: e.pointerType !== 'mouse' };
    moved = false;
    window.addEventListener('pointermove', move, { passive: false });
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', cancel);
    window.addEventListener('touchmove', stopTouch, { passive: false });
    if (start.touch) timer = setTimeout(() => (navigator.vibrate?.(15), begin()), 380);
  }

  function blockMenu(e: Event) {
    if (dragging) e.preventDefault();
  }

  node.addEventListener('pointerdown', down);
  node.addEventListener('contextmenu', blockMenu);
  return {
    update(next: SortOptions) {
      opts = next;
      mark();
    },
    destroy() {
      cancel();
      node.removeEventListener('pointerdown', down);
      node.removeEventListener('contextmenu', blockMenu);
    },
  };
}
