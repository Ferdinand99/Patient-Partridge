// The picture tools on the pages: a box over each picture the engine lists, handles on the picked
// one to resize it, and the pointer and the keyboard to move it. The engine draws the pictures into
// the page picture; what is here takes the pointer and the keyboard and says what each box is to a
// screen reader.
//
// Boxes are placed with percentages of the page, so they stay right at any zoom without being
// placed again. A move or a resize is shown while the pointer is down and told to the controller
// when it ends; the controller decides what to ask the engine and shows the result with `show`.

import { clientToPage, percentOf } from "../lib/annotations";
import {
  HANDLES,
  HANDLE_LABELS,
  describePicture,
  moveRect,
  resizeRect,
  sameRect,
  type Handle,
  type Picture,
  type Rect,
} from "../lib/edit";
import type { PageSizePt } from "./layout";

export interface EditLayerEvents {
  /** A page is on the screen: show its pictures with `show`. */
  pageReady(page: number): void;
  /** A box was picked, or (with null) nothing is. */
  select(page: number, index: number | null): void;
  /** A box was moved or resized. */
  transform(page: number, index: number, rect: Rect): void;
  /** Delete on a picked box. */
  remove(page: number, index: number): void;
  /** Enter on a picked box. */
  replace(page: number, index: number): void;
}

interface PageState {
  el: HTMLElement;
  root: HTMLElement;
  boxes: HTMLElement;
  items: Picture[];
}

interface Drag {
  page: number;
  pointerId: number;
  start: [number, number];
  /** The pointer at the start, in screen pixels. */
  client: [number, number];
  moved: boolean;
  index: number;
  from: Rect;
  rect: Rect;
  handle: Handle | null;
  box: HTMLElement;
}

/** How far the pointer must move before a press on a box becomes a drag, in screen pixels. */
const DRAG_DISTANCE = 4;

const KEY_STEP = 1;
const KEY_STEP_BIG = 10;

export class EditLayer {
  private readonly pages = new Map<number, PageState>();
  private selected: { page: number; index: number } | null = null;
  private held = false;
  private destroyed = false;
  private drag: Drag | null = null;

  constructor(
    private readonly sizes: PageSizePt[],
    private readonly events: EditLayerEvents,
  ) {}

  // ---- the pages ---------------------------------------------------------------------------

  mount(page: number, pageEl: HTMLElement): void {
    if (this.destroyed) return;
    const root = document.createElement("div");
    root.className = "edit-layer";
    root.inert = this.held;
    const boxes = document.createElement("div");
    boxes.className = "edit-boxes";
    root.append(boxes);
    pageEl.append(root);
    this.pages.set(page, { el: pageEl, root, boxes, items: [] });
    this.events.pageReady(page);
  }

  unmount(page: number): void {
    if (this.drag?.page === page) this.drag = null;
    this.pages.get(page)?.root.remove();
    this.pages.delete(page);
  }

  /** Shows the pictures of a page. */
  show(page: number, items: Picture[]): void {
    const state = this.pages.get(page);
    if (!state || this.destroyed) return;
    state.items = items;
    if (this.selected?.page === page && !items.some((p) => p.index === this.selected?.index)) {
      this.selected = null;
      this.events.select(page, null);
    }
    this.paint(page);
  }

  /** The pictures last shown on a page. */
  itemsOf(page: number): Picture[] {
    return this.pages.get(page)?.items ?? [];
  }

  /** The pages that are on the screen. */
  get mountedPages(): number[] {
    return [...this.pages.keys()];
  }

  // ---- state -------------------------------------------------------------------------------

  /** A change to the document is under way: nothing is picked, moved or resized. */
  setHeld(held: boolean): void {
    this.held = held;
    for (const state of this.pages.values()) state.root.inert = held;
    if (held) this.cancelDrag();
  }

  get picked(): { page: number; index: number } | null {
    return this.selected;
  }

  /** The picture that is picked, if its page is on the screen. */
  get pickedPicture(): Picture | null {
    const s = this.selected;
    return s ? (this.itemsOf(s.page).find((p) => p.index === s.index) ?? null) : null;
  }

  /** Picks a box (or, with null, none). Does not tell the controller. */
  select(page: number | null, index: number | null): void {
    this.selected = page !== null && index !== null ? { page, index } : null;
    this.applyPicks();
  }

  /** Takes over what the layer it replaces held: the hold (the pick is not taken, it may mean another picture now). */
  inherit(old: EditLayer): void {
    this.held = old.held;
  }

  /** Puts the keyboard focus on the picked box. */
  focusPicked(): void {
    if (!this.selected) return;
    this.boxElement(this.selected.page, this.selected.index)?.focus({ preventScroll: true });
  }

  destroy(): void {
    this.destroyed = true;
    for (const state of this.pages.values()) state.root.remove();
    this.pages.clear();
    this.drag = null;
  }

  // ---- drawing -----------------------------------------------------------------------------

  private boxElement(page: number, index: number): HTMLElement | null {
    const state = this.pages.get(page);
    if (!state) return null;
    for (const el of state.boxes.children) {
      if (el instanceof HTMLElement && el.dataset.index === String(index)) return el;
    }
    return null;
  }

  private place(el: HTMLElement, page: number, rect: Rect): void {
    const size = this.sizes[page];
    el.style.left = percentOf(rect[0], size.width);
    el.style.top = percentOf(rect[1], size.height);
    el.style.width = percentOf(Math.max(rect[2] - rect[0], 0), size.width);
    el.style.height = percentOf(Math.max(rect[3] - rect[1], 0), size.height);
  }

  /** The marks of the pick and the handles, on the boxes as they are. */
  private applyPicks(): void {
    for (const [page, state] of this.pages) {
      for (const el of state.boxes.children) {
        if (!(el instanceof HTMLElement)) continue;
        const index = Number(el.dataset.index ?? "-1");
        const item = state.items.find((p) => p.index === index);
        if (!item) continue;
        this.mark(el, page, item, this.selected?.page === page && this.selected.index === index);
      }
    }
  }

  private mark(box: HTMLElement, page: number, item: Picture, picked: boolean): void {
    box.classList.toggle("edit-box-picked", picked);
    if (picked) box.setAttribute("aria-current", "true");
    else box.removeAttribute("aria-current");
    const handles = box.querySelectorAll(".edit-handle");
    if (!picked || !item.can.resize) {
      for (const h of handles) h.remove();
      return;
    }
    if (handles.length > 0) return;
    for (const handle of HANDLES) {
      const h = document.createElement("div");
      h.className = `edit-handle edit-handle-${handle}`;
      h.dataset.handle = handle;
      h.tabIndex = 0;
      h.setAttribute("role", "button");
      h.setAttribute("aria-label", `Resize the picture from the ${HANDLE_LABELS[handle]}`);
      h.addEventListener("pointerdown", (e) => this.onBoxDown(e, page, item, box, handle));
      h.addEventListener("keydown", (e) => this.onHandleKey(e, page, item, handle));
      box.append(h);
    }
  }

  private paint(page: number): void {
    const state = this.pages.get(page);
    if (!state) return;
    const active = document.activeElement;
    const hadFocus = active instanceof HTMLElement && state.boxes.contains(active);
    const focusIndex = hadFocus ? Number((active as HTMLElement).closest<HTMLElement>(".edit-box")?.dataset.index ?? "-1") : -1;
    const focusHandle = hadFocus ? ((active as HTMLElement).dataset.handle ?? null) : null;
    state.boxes.replaceChildren();
    state.items.forEach((item, n) => {
      const picked = this.selected?.page === page && this.selected.index === item.index;
      const box = document.createElement("div");
      box.className = "edit-box";
      box.tabIndex = 0;
      box.setAttribute("role", "group");
      box.dataset.index = String(item.index);
      box.setAttribute("aria-label", describePicture(item, n + 1, page));
      box.title = describePicture(item, n + 1, page);
      this.place(box, page, item.rect);
      box.addEventListener("pointerdown", (e) => this.onBoxDown(e, page, item, box, null));
      box.addEventListener("pointermove", (e) => this.onDragMove(e));
      box.addEventListener("pointerup", (e) => this.onDragUp(e));
      box.addEventListener("pointercancel", () => this.cancelDrag());
      box.addEventListener("keydown", (e) => this.onBoxKey(e, page, item));
      box.addEventListener("focus", () => this.pick(page, item.index));
      this.mark(box, page, item, picked);
      state.boxes.append(box);
    });
    // A drag whose box was made again (the page was shown again meanwhile) has nothing to follow any
    // more: it ends, and the pointer is let go, so that the next press starts a new one.
    if (this.drag && this.drag.page === page && !state.boxes.contains(this.drag.box)) this.drag = null;
    if (focusIndex >= 0) {
      const el = this.boxElement(page, focusIndex);
      const target = focusHandle ? el?.querySelector<HTMLElement>(`[data-handle="${focusHandle}"]`) : el;
      (target ?? el)?.focus({ preventScroll: true });
    }
  }

  /** Picks a box that was reached by the keyboard or the pointer, and tells the controller once. */
  private pick(page: number, index: number): void {
    if (this.selected?.page === page && this.selected.index === index) return;
    this.selected = { page, index };
    this.applyPicks();
    this.events.select(page, index);
  }

  // ---- the pointer on a box ----------------------------------------------------------------

  private scale(page: number): { box: DOMRect; size: PageSizePt } | null {
    const state = this.pages.get(page);
    if (!state) return null;
    const box = state.el.getBoundingClientRect();
    if (box.width <= 0 || box.height <= 0) return null;
    return { box, size: this.sizes[page] };
  }

  private onBoxDown(e: PointerEvent, page: number, item: Picture, box: HTMLElement, handle: Handle | null): void {
    if (this.held || e.button !== 0 || this.drag) return;
    const s = this.scale(page);
    if (!s) return;
    e.stopPropagation();
    this.pick(page, item.index);
    // The press takes no focus by itself (it is stopped below, so that it does not select text), and the
    // keys of a picked picture need it.
    (box.classList.contains("edit-box") ? box : box.closest<HTMLElement>(".edit-box"))?.focus({ preventScroll: true });
    if (!(handle ? item.can.resize : item.can.move)) return;
    this.drag = {
      page,
      pointerId: e.pointerId,
      start: clientToPage(s.box, s.size, e.clientX, e.clientY),
      client: [e.clientX, e.clientY],
      moved: false,
      index: item.index,
      from: [...item.rect],
      rect: [...item.rect],
      handle,
      box: box.classList.contains("edit-box") ? box : (box.closest<HTMLElement>(".edit-box") ?? box),
    };
    (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
    // A press on a handle must not start a move of the box under it.
    e.preventDefault();
  }

  private onDragMove(e: PointerEvent): void {
    const d = this.drag;
    if (!d || e.pointerId !== d.pointerId) return;
    if (!d.moved && Math.hypot(e.clientX - d.client[0], e.clientY - d.client[1]) < DRAG_DISTANCE) return;
    d.moved = true;
    const s = this.scale(d.page);
    if (!s) return;
    const now = clientToPage(s.box, s.size, e.clientX, e.clientY);
    const dx = now[0] - d.start[0];
    const dy = now[1] - d.start[1];
    d.rect = d.handle ? resizeRect(d.from, d.handle, dx, dy) : moveRect(d.from, dx, dy, s.size);
    this.place(d.box, d.page, d.rect);
  }

  private onDragUp(e: PointerEvent): void {
    const d = this.drag;
    if (!d || e.pointerId !== d.pointerId) return;
    this.drag = null;
    (e.currentTarget as HTMLElement).releasePointerCapture?.(e.pointerId);
    if (!d.moved) return;
    if (sameRect(d.rect, d.from)) {
      this.place(d.box, d.page, d.from);
      return;
    }
    this.events.transform(d.page, d.index, d.rect);
  }

  /** A drag that is over without a change (the pointer was cancelled, or Escape): the box goes back. */
  cancelDrag(): boolean {
    const d = this.drag;
    if (!d) return false;
    this.drag = null;
    this.place(d.box, d.page, d.from);
    return true;
  }

  // ---- the keyboard on a box ---------------------------------------------------------------

  private onBoxKey(e: KeyboardEvent, page: number, item: Picture): void {
    if (this.held || e.target !== e.currentTarget) return;
    const arrows: Record<string, [number, number]> = {
      ArrowLeft: [-1, 0],
      ArrowRight: [1, 0],
      ArrowUp: [0, -1],
      ArrowDown: [0, 1],
    };
    if (e.key === " " || e.key === "Enter") {
      e.preventDefault();
      e.stopPropagation();
      if (!(this.selected?.page === page && this.selected.index === item.index)) this.pick(page, item.index);
      else if (e.key === "Enter" && item.can.replace) this.events.replace(page, item.index);
      return;
    }
    if (e.key === "Escape") {
      if (this.cancelDrag()) {
        e.preventDefault();
        e.stopPropagation();
        return;
      }
      e.preventDefault();
      e.stopPropagation();
      this.selected = null;
      this.applyPicks();
      this.events.select(page, null);
      return;
    }
    if ((e.key === "Delete" || e.key === "Backspace") && item.can.delete) {
      e.preventDefault();
      e.stopPropagation();
      this.events.remove(page, item.index);
      return;
    }
    const arrow = arrows[e.key];
    if (arrow && !e.ctrlKey && !e.metaKey) {
      e.preventDefault();
      e.stopPropagation();
      const step = e.shiftKey ? KEY_STEP_BIG : KEY_STEP;
      // Alt turns the arrows into a resize from the bottom right corner.
      if (e.altKey ? !item.can.resize : !item.can.move) return;
      const rect = e.altKey
        ? resizeRect(item.rect, "se", arrow[0] * step, arrow[1] * step)
        : moveRect(item.rect, arrow[0] * step, arrow[1] * step, this.sizes[page]);
      if (!sameRect(rect, item.rect, 0.001)) this.events.transform(page, item.index, rect);
    }
  }

  private onHandleKey(e: KeyboardEvent, page: number, item: Picture, handle: Handle): void {
    if (this.held) return;
    const arrows: Record<string, [number, number]> = {
      ArrowLeft: [-1, 0],
      ArrowRight: [1, 0],
      ArrowUp: [0, -1],
      ArrowDown: [0, 1],
    };
    const arrow = arrows[e.key];
    if (!arrow) return;
    e.preventDefault();
    e.stopPropagation();
    const step = e.shiftKey ? KEY_STEP_BIG : KEY_STEP;
    const rect = resizeRect(item.rect, handle, arrow[0] * step, arrow[1] * step);
    if (!sameRect(rect, item.rect, 0.001)) this.events.transform(page, item.index, rect);
  }
}
