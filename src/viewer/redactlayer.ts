// Redaction on the pages: a drag marks a region, each mark shows as a hatched box (a press on its
// cross takes it away), and the preview of a plan outlines everything that goes whole, beyond the
// marks too (the whole run of text, the whole image). Boxes are placed with percentages of the
// page, so they stay right at any zoom.

import { clientToPage, percentOf } from "../lib/annotations";
import { dragRect, type PlanItemView, type Rect, type RedactMark } from "../lib/redact";
import type { PageSizePt } from "./layout";

export interface RedactLayerEvents {
  /** A region was marked on a page (from 0). */
  mark(mark: RedactMark): void;
  /** The mark at this place of the list was taken away. */
  unmark(index: number): void;
}

interface PageState {
  el: HTMLElement;
  root: HTMLElement;
}

export class RedactLayer {
  private readonly pages = new Map<number, PageState>();
  private marks: RedactMark[] = [];
  private items: PlanItemView[] = [];
  private held = false;
  private destroyed = false;
  private drag: { page: number; pointerId: number; start: [number, number]; box: HTMLElement } | null = null;
  // A drag is followed on the window: the page under it may be drawn again while it goes on.
  private readonly onMove = (e: PointerEvent) => this.move(e);
  private readonly onUp = (e: PointerEvent) => this.up(e);
  private readonly onCancel = () => this.cancel();

  constructor(
    private readonly sizes: PageSizePt[],
    private readonly events: RedactLayerEvents,
  ) {}

  mount(page: number, pageEl: HTMLElement): void {
    if (this.destroyed) return;
    const root = document.createElement("div");
    root.className = "redact-layer";
    root.inert = this.held;
    root.addEventListener("pointerdown", (e) => this.down(page, e));
    pageEl.append(root);
    this.pages.set(page, { el: pageEl, root });
    this.paint(page);
  }

  unmount(page: number): void {
    if (this.drag?.page === page) this.drag = null;
    this.pages.get(page)?.root.remove();
    this.pages.delete(page);
  }

  /** The marks to show (all pages). */
  showMarks(marks: RedactMark[]): void {
    this.marks = marks.slice();
    for (const page of this.pages.keys()) this.paint(page);
  }

  /** What the last plan takes out (pages from 1), or nothing. */
  showPlan(items: PlanItemView[]): void {
    this.items = items.slice();
    for (const page of this.pages.keys()) this.paint(page);
  }

  setHeld(held: boolean): void {
    this.held = held;
    for (const s of this.pages.values()) s.root.inert = held;
  }

  destroy(): void {
    this.cancel();
    this.destroyed = true;
    for (const page of [...this.pages.keys()]) this.unmount(page);
  }

  /** Takes over the marks and the plan of the layer it replaces (the pages changed). */
  inherit(old: RedactLayer): void {
    this.marks = old.marks;
    this.items = old.items;
    this.setHeld(old.held);
  }

  get mountedPages(): number[] {
    return [...this.pages.keys()];
  }

  private place(el: HTMLElement, page: number, r: Rect): void {
    const size = this.sizes[page];
    if (!size) return;
    el.style.left = percentOf(r[0], size.width);
    el.style.top = percentOf(r[1], size.height);
    el.style.width = percentOf(r[2] - r[0], size.width);
    el.style.height = percentOf(r[3] - r[1], size.height);
  }

  private paint(page: number): void {
    const state = this.pages.get(page);
    if (!state) return;
    state.root.replaceChildren();
    for (const item of this.items) {
      if (item.page - 1 !== page) continue;
      const box = document.createElement("div");
      box.className = `redact-item redact-item-${item.kind}`;
      box.title = `Goes whole: ${item.kind}`;
      this.place(box, page, item.rect);
      state.root.append(box);
    }
    this.marks.forEach((m, index) => {
      if (m.page !== page) return;
      const box = document.createElement("div");
      box.className = "redact-mark";
      box.setAttribute("role", "img");
      box.setAttribute("aria-label", `Marked to redact, region ${index + 1}`);
      this.place(box, page, m.rect);
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "redact-unmark";
      remove.textContent = "×";
      remove.setAttribute("aria-label", `Remove region ${index + 1}`);
      remove.addEventListener("pointerdown", (e) => e.stopPropagation());
      remove.addEventListener("click", (e) => {
        e.stopPropagation();
        this.events.unmark(index);
      });
      box.append(remove);
      state.root.append(box);
    });
  }

  private point(page: number, e: PointerEvent): [number, number] | null {
    const state = this.pages.get(page);
    const size = this.sizes[page];
    if (!state || !size) return null;
    return clientToPage(state.root.getBoundingClientRect(), size, e.clientX, e.clientY);
  }

  private down(page: number, e: PointerEvent): void {
    if (this.held || e.button !== 0) return;
    const start = this.point(page, e);
    const state = this.pages.get(page);
    if (!start || !state) return;
    e.preventDefault();
    const box = document.createElement("div");
    box.className = "redact-mark redact-drawing";
    state.root.append(box);
    this.drag = { page, pointerId: e.pointerId, start, box };
    window.addEventListener("pointermove", this.onMove);
    window.addEventListener("pointerup", this.onUp);
    window.addEventListener("pointercancel", this.onCancel);
  }

  private stopFollowing(): void {
    window.removeEventListener("pointermove", this.onMove);
    window.removeEventListener("pointerup", this.onUp);
    window.removeEventListener("pointercancel", this.onCancel);
  }

  private move(e: PointerEvent): void {
    const d = this.drag;
    if (!d || e.pointerId !== d.pointerId) return;
    const at = this.point(d.page, e);
    if (!at) return;
    const r: Rect = [Math.min(d.start[0], at[0]), Math.min(d.start[1], at[1]), Math.max(d.start[0], at[0]), Math.max(d.start[1], at[1])];
    this.place(d.box, d.page, r);
  }

  private up(e: PointerEvent): void {
    const d = this.drag;
    if (!d || e.pointerId !== d.pointerId) return;
    this.drag = null;
    this.stopFollowing();
    d.box.remove();
    const at = this.point(d.page, e);
    const rect = at ? dragRect(d.start, at) : null;
    if (rect) this.events.mark({ page: d.page, rect });
  }

  private cancel(): void {
    this.stopFollowing();
    this.drag?.box.remove();
    this.drag = null;
  }
}
