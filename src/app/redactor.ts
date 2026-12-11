// Redaction of whole objects in the window: a mode in which a drag on a page marks a region, a
// preview that asks the engine what the marks take out (and shows it on the pages, beyond the marks
// too), and an apply that cannot be undone. Everything a mark meets goes whole: the engine works the
// plan out on a copy of the document and checks its result before it can be applied; the window
// sees boxes, kinds and counts, never what is removed.
//
// The apply is run like a page tool (`PageOps.change`): one change at a time, with the pages held.
// It empties the history of the document (a step back would bring the content back), and the app
// process saves a redacted document to a new file only.

import { toAppError, type AppErrorLike } from "../lib/errors";
import {
  BLACK,
  MAX_MARKS,
  alsoLabel,
  alsoMarks,
  appliedLine,
  clearHelps,
  describeRedactError,
  flattenHelps,
  foreignHelps,
  planLines,
  planNote,
  type ForeignAnswer,
  type PlanView,
  type RedactApi,
  type RedactMark,
} from "../lib/redact";
import { RedactLayer } from "../viewer/redactlayer";
import type { DocumentView } from "../viewer/viewer";
import type { EditHistory } from "./history";
import type { NoticeOptions, NoticeResult } from "./notice";
import type { PageOps } from "./pageops";
import type { PageSizePt } from "../viewer/layout";

export interface RedactTarget {
  doc: number;
  name: string;
  view: DocumentView;
  history: EditHistory;
  pages: PageSizePt[];
  /** The file was signed here: it is not changed. */
  signed: boolean;
}

export interface RedactorHost {
  target(): RedactTarget | null;
  ops: PageOps;
  notice(options: NoticeOptions): Promise<NoticeResult>;
  announce(text: string): void;
  /** The bar has to look at the state again. */
  changed(): void;
  /** The engine of a document was lost, and the document with it. */
  lost(doc: number, error: AppErrorLike): Promise<void>;
  /** A page changed (its thumbnail has to be drawn again). */
  pageChanged(doc: number, page: number): void;
}

const OK = [{ id: "ok", label: "OK", primary: true }];

export class Redactor {
  private opened = false;
  private attached: { doc: number; view: DocumentView } | null = null;
  private readonly marks = new Map<number, RedactMark[]>();
  private plans = new Map<number, PlanView>();
  private busy = false;
  /** Make refused pages flat; empty shared fields everywhere. */
  flattenRefused = false;
  clearSharedFields = false;
  /** Take out only what lies under the marks (the marked letters of a line of text, the pixels of
   * a picture under them), where the engine can. */
  partial = true;
  /** The answer to the redaction marks of another program in the document. */
  foreign: ForeignAnswer = "keep";
  /** A line for the bar, or null. */
  note: string | null = null;

  constructor(
    private readonly api: RedactApi,
    private readonly host: RedactorHost,
  ) {}

  get open(): boolean {
    return this.opened;
  }

  /** The marks of the document in front. */
  get currentMarks(): RedactMark[] {
    const t = this.host.target();
    return t ? (this.marks.get(t.doc) ?? []) : [];
  }

  /** The last preview of the document in front, while its marks did not change. */
  get currentPlan(): PlanView | null {
    const t = this.host.target();
    return t ? (this.plans.get(t.doc) ?? null) : null;
  }

  get canPreview(): boolean {
    return !this.busy && this.currentMarks.length > 0;
  }

  get canApply(): boolean {
    return !this.busy && this.currentPlan?.applies === true;
  }

  /** Whether the last preview has refusals that the two choices answer. */
  get offersFlatten(): boolean {
    const p = this.currentPlan;
    return p !== null && flattenHelps(p);
  }

  get offersClear(): boolean {
    const p = this.currentPlan;
    return p !== null && clearHelps(p);
  }

  /** Whether the last preview was refused for redaction marks of another program. */
  get offersForeign(): boolean {
    const p = this.currentPlan;
    return p !== null && foreignHelps(p);
  }

  /** The words of the offer to mark what the last preview found on other pages too, or null. */
  get alsoOffer(): string | null {
    const p = this.currentPlan;
    return p ? alsoLabel(p) : null;
  }

  /** Marks the places the last preview found on other pages too ("Mark the same on page 2"). */
  markAlso(): number {
    const p = this.currentPlan;
    if (!p || this.busy) return 0;
    const n = this.addMarks(alsoMarks(p));
    this.host.announce(n === 1 ? "1 more region marked" : `${n} more regions marked`);
    return n;
  }

  openMode(): void {
    this.opened = true;
    this.attach();
    this.host.changed();
  }

  closeMode(): void {
    this.opened = false;
    this.detach();
    this.host.changed();
  }

  /** The document in front changed (another tab): the layer follows it. */
  follow(): void {
    if (!this.opened) return;
    this.attach();
    this.host.changed();
  }

  /** Marks regions (from a search: "Redact all hits") on the document in front, and opens the mode. */
  addMarks(marks: RedactMark[]): number {
    const t = this.host.target();
    if (!t) return 0;
    const list = this.marks.get(t.doc) ?? [];
    let added = 0;
    for (const m of marks) {
      if (list.length >= MAX_MARKS) break;
      if (list.some((o) => o.page === m.page && o.rect.every((v, i) => Math.abs(v - m.rect[i]) < 0.01))) continue;
      list.push(m);
      added++;
    }
    this.marks.set(t.doc, list);
    this.dropPlan(t.doc);
    if (!this.opened) this.openMode();
    else this.paint();
    return added;
  }

  /** Takes every mark of the document in front away. */
  clearMarks(): void {
    const t = this.host.target();
    if (!t) return;
    this.marks.delete(t.doc);
    this.dropPlan(t.doc);
    this.paint();
  }

  /** Asks the engine what the marks take out, and shows it. */
  async preview(): Promise<PlanView | null> {
    const t = this.host.target();
    const marks = this.currentMarks;
    if (!t || marks.length === 0 || this.busy) return null;
    if (t.signed) {
      this.note = "This document was signed here: it is not changed.";
      this.host.changed();
      return null;
    }
    this.busy = true;
    this.host.changed();
    try {
      const plan = await this.host.ops.step(t.doc, () =>
        this.api.plan(t.doc, marks, {
          fill: BLACK,
          flattenRefused: this.flattenRefused,
          clearSharedFields: this.clearSharedFields,
          partial: this.partial,
          foreign: this.foreign,
        }),
      );
      this.plans.set(t.doc, plan);
      this.note = planNote(plan);
      this.paint();
      this.host.announce(planLines(plan).join(" "));
      return plan;
    } catch (e) {
      await this.failed(t.doc, e);
      return null;
    } finally {
      this.busy = false;
      this.host.changed();
    }
  }

  /** Applies the last preview, after a yes. It cannot be undone. */
  async apply(): Promise<boolean> {
    const t = this.host.target();
    const plan = this.currentPlan;
    if (!t || !plan || !plan.applies || this.busy) return false;
    const answer = await this.host.notice({
      title: "Redact for good?",
      detail: `${planLines(plan).join(" ")} This cannot be undone, and the document is saved as a new file.`,
      buttons: [
        { id: "cancel", label: "Cancel" },
        { id: "redact", label: "Redact", primary: true },
      ],
    });
    if (answer.button !== "redact") return false;
    this.busy = true;
    this.host.changed();
    try {
      const applied = await this.host.ops.change(
        t.doc,
        "Redacting",
        async (target) => {
          const a = await this.api.apply(t.doc, plan.id);
          // The engine loaded the document anew: a step back would bring the content back.
          target.history.reset();
          target.history.markUnsaved();
          return a;
        },
        { held: true },
      );
      if (!applied) return false;
      this.host.ops.restored(t.doc, t.pages);
      const pages = new Set(plan.items.map((i) => i.page - 1).concat(plan.flattened.map((p) => p - 1)));
      for (const p of pages) this.host.pageChanged(t.doc, p);
      this.marks.delete(t.doc);
      this.dropPlan(t.doc);
      this.paint();
      this.note = appliedLine(applied);
      this.host.announce(this.note);
      void this.host.notice({ title: "Redacted", detail: this.note, buttons: OK });
      return true;
    } catch (e) {
      await this.failed(t.doc, e);
      return false;
    } finally {
      this.busy = false;
      this.host.changed();
    }
  }

  private async failed(doc: number, e: unknown): Promise<void> {
    const err = toAppError(e);
    if (err.code === "engine_stopped" || err.code === "engine_unavailable") {
      await this.host.lost(doc, err);
      return;
    }
    this.dropPlan(doc);
    this.paint();
    this.note = describeRedactError(err.code, err.message);
    void this.host.notice({ title: "Nothing was redacted", detail: this.note, buttons: OK });
  }

  private dropPlan(doc: number): void {
    this.plans.delete(doc);
    this.note = null;
  }

  private attach(): void {
    const t = this.host.target();
    if (this.attached && (!t || this.attached.view !== t.view)) this.detach();
    if (!t || this.attached) return this.paint();
    const doc = t.doc;
    t.view.setRedacting(
      (pages) =>
        new RedactLayer(pages, {
          mark: (m) => {
            const list = this.marks.get(doc) ?? [];
            if (list.length >= MAX_MARKS) return;
            list.push(m);
            this.marks.set(doc, list);
            this.dropPlan(doc);
            this.paint();
            this.host.changed();
          },
          unmark: (index) => {
            const list = this.marks.get(doc) ?? [];
            list.splice(index, 1);
            this.marks.set(doc, list);
            this.dropPlan(doc);
            this.paint();
            this.host.changed();
          },
        }),
    );
    this.attached = { doc, view: t.view };
    this.paint();
  }

  private detach(): void {
    this.attached?.view.setRedacting(null);
    this.attached = null;
  }

  private paint(): void {
    const a = this.attached;
    const layer = a?.view.redactLayer;
    if (!a || !layer) return;
    layer.showMarks(this.marks.get(a.doc) ?? []);
    layer.showPlan(this.plans.get(a.doc)?.items ?? []);
  }
}
