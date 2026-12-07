// The picture tools of the window: the mode that puts a box over each picture of the pages in front,
// and what a press, a drag or a key on a box leads to (move, resize, replace, delete), each as one
// change of the document and one step of its history.
//
// The engine lists the pictures of a page and makes the changes (src-tauri/src/edit.rs). A change is
// run like a page tool (`PageOps.change`): after what is under way was settled, one at a time, with
// the pages held while it works. A move and a resize are taken back by putting the picture in the
// box it had (the history names the picture by its place on the page and finds its token again); a
// delete and a replacement go back to the copy of the document that the engine keeps for them
// (`PageOps.snapshotStep`), which is also how the page tools do it.
//
// Whatever the engine says about a picture is used as text and numbers only.

import {
  PICTURE_WORDS,
  describePictureError,
  sameRect,
  sameSize,
  type Picture,
  type PictureToolsApi,
  type Rect,
} from "../lib/edit";
import { isEngineLost, toAppError, type AppErrorLike } from "../lib/errors";
import type { PageSizePt } from "../viewer/layout";
import { EditLayer, type EditLayerEvents } from "../viewer/editlayer";
import type { DocumentView } from "../viewer/viewer";
import type { Edit, EditHistory } from "./history";
import type { NoticeOptions, NoticeResult } from "./notice";
import type { PageOps, PageTarget } from "./pageops";

/** What the tools need to know of the document in front. */
export interface PictureTarget extends PageTarget {
  view: DocumentView;
  history: EditHistory;
  /** The file was signed here: it is not changed. */
  signed: boolean;
}

export interface PictureEditorHost {
  target(): PictureTarget | null;
  /** The document with this number, whether or not it is the one in front. */
  targetOf(doc: number): PictureTarget | null;
  ops: PageOps;
  notice(options: NoticeOptions): Promise<NoticeResult>;
  /** Says something to a screen reader. */
  announce(text: string): void;
  /** The bar has to look at the state again. */
  changed(): void;
  /** The engine of a document was lost, and the document with it. */
  lost(doc: number, error: AppErrorLike): Promise<void>;
  /** The picture of a page changed (the thumbnail of it has to be drawn again). */
  pageChanged(doc: number, page: number): void;
}

const OK = [{ id: "ok", label: "OK", primary: true }];

export class PictureEditor {
  private opened = false;
  private attached: { doc: number; view: DocumentView } | null = null;
  private pick: { page: number; index: number } | null = null;
  /** The pages each picture note was told for, by document. */
  private readonly told = new Set<string>();

  constructor(
    private readonly api: PictureToolsApi,
    private readonly host: PictureEditorHost,
  ) {}

  get open(): boolean {
    return this.opened;
  }

  /** The picture that is picked, when its page is on the screen. */
  private get picked(): Picture | null {
    return this.attached?.view.editLayer?.pickedPicture ?? null;
  }

  get canRemove(): boolean {
    return this.picked?.can.delete ?? false;
  }

  get canReplace(): boolean {
    return this.picked?.can.replace ?? false;
  }

  /** A line for the bar: what deleting is not, and why a page cannot be edited. */
  get note(): string {
    return PICTURE_WORDS.barNote;
  }

  // ---- the mode -----------------------------------------------------------------------------

  /** Turns the tools on for the document in front. */
  openMode(): void {
    const target = this.host.target();
    if (!target) return;
    this.opened = true;
    this.attach(target);
    this.host.announce(PICTURE_WORDS.open);
    this.host.changed();
  }

  closeMode(): void {
    this.opened = false;
    this.detach();
    this.host.changed();
  }

  /** The document in front is another one: the layer moves with it. */
  followTab(): void {
    if (!this.opened) return;
    const target = this.host.target();
    if (this.attached && target && this.attached.doc === target.doc && this.attached.view === target.view) return;
    this.detach();
    if (target) this.attach(target);
    this.host.changed();
  }

  /** A document was closed. */
  forget(doc: number): void {
    if (this.attached?.doc === doc) {
      this.attached = null;
      this.pick = null;
    }
    for (const key of [...this.told]) if (key.startsWith(`${doc}:`)) this.told.delete(key);
  }

  /** The pages of a document changed: what was picked may be another picture now. */
  pagesChanged(doc: number): void {
    if (this.attached?.doc !== doc) return;
    this.pick = null;
    this.host.changed();
  }

  private attach(target: PictureTarget): void {
    if (target.signed) return;
    this.attached = { doc: target.doc, view: target.view };
    const doc = target.doc;
    target.view.setEditing((pages) => this.makeLayer(doc, pages));
  }

  private detach(): void {
    const attached = this.attached;
    this.attached = null;
    this.pick = null;
    attached?.view.setEditing(null);
  }

  private makeLayer(doc: number, pages: PageSizePt[]): EditLayer {
    const events: EditLayerEvents = {
      pageReady: (page) => void this.load(doc, page),
      select: (page, index) => {
        this.pick = index === null ? null : { page, index };
        this.host.changed();
        const p = this.picked;
        if (p && index !== null) this.host.announce(`Picture picked on page ${page + 1}.`);
      },
      transform: (page, index, rect) => void this.transform(doc, page, index, rect),
      remove: (page, index) => void this.remove(doc, page, index),
      replace: (page, index) => void this.replace(doc, page, index),
    };
    return new EditLayer(pages, events);
  }

  // ---- what the engine lists ----------------------------------------------------------------

  /** Asks for the pictures of a page and shows them. */
  private async load(doc: number, page: number): Promise<void> {
    const layer = this.layerOf(doc);
    if (!layer) return;
    try {
      const items = await this.api.listPictures(doc, page);
      // The page may have scrolled away, or the layer been made again, while the engine answered.
      const now = this.layerOf(doc);
      if (now !== layer) return;
      now.show(page, items);
      this.host.changed();
    } catch (e) {
      await this.failed(doc, e);
    }
  }

  private layerOf(doc: number): EditLayer | null {
    return this.attached?.doc === doc ? (this.attached.view.editLayer ?? null) : null;
  }

  /** The page was changed by a tool: it is drawn afresh, its pictures are listed again and its thumbnail follows. */
  private async refresh(doc: number, page: number): Promise<void> {
    const target = this.host.targetOf(doc);
    target?.view.invalidatePage(page);
    this.host.pageChanged(doc, page);
    await this.load(doc, page);
  }

  // ---- the changes --------------------------------------------------------------------------

  private async transform(doc: number, page: number, index: number, rect: Rect): Promise<void> {
    const picture = this.layerOf(doc)?.itemsOf(page).find((p) => p.index === index);
    if (!picture) return;
    const before = picture.rect;
    const move = sameSize(before, rect);
    const label = move ? "Move picture" : "Resize picture";
    await this.host.ops.change(doc, move ? "Moving the picture" : "Resizing the picture", async (t) => {
      try {
        const item = move
          ? await this.api.movePicture(doc, page, index, picture.token, rect[0] - before[0], rect[1] - before[1])
          : await this.api.resizePicture(doc, page, index, picture.token, rect);
        t.history.push(this.placed(doc, label, page, index, before, item.rect));
        this.host.announce(move ? "Picture moved." : "Picture resized.");
        return true;
      } catch (e) {
        await this.failed(doc, e);
        return false;
      }
    });
    // A refusal or a failure puts the box back where the engine has the picture.
    await this.refresh(doc, page);
  }

  /** The edit of a move or a resize: the picture is put in the box it had, or in the box it came to. */
  private placed(doc: number, label: string, page: number, index: number, before: Rect, after: Rect): Edit {
    const go = (from: Rect, to: Rect) =>
      this.host.ops.step(doc, async () => {
        const list = await this.api.listPictures(doc, page);
        const p = list.find((x) => x.index === index);
        if (!p || !sameRect(p.rect, from, 0.5)) throw { code: "edit_stale", message: PICTURE_WORDS.notThere };
        await this.api.resizePicture(doc, page, index, p.token, to);
        await this.refresh(doc, page);
      });
    return { label, undo: () => go(after, before), redo: () => go(before, after) };
  }

  /** Deletes the picked picture. */
  removePicked(): void {
    const pick = this.pick;
    if (pick && this.attached) void this.remove(this.attached.doc, pick.page, pick.index);
  }

  private async remove(doc: number, page: number, index: number): Promise<void> {
    const picture = this.layerOf(doc)?.itemsOf(page).find((p) => p.index === index);
    if (!picture || !picture.can.delete) return;
    const changed = await this.host.ops.change(doc, "Deleting the picture", async (t) => {
      try {
        const snapshot = await this.api.deletePicture(doc, page, index, picture.token);
        const step = this.host.ops.snapshotStep(doc, "Delete picture", snapshot);
        if (step) t.history.push(step);
        this.host.announce("Picture deleted.");
        return true;
      } catch (e) {
        await this.failed(doc, e);
        return false;
      }
    });
    this.pick = null;
    await this.refresh(doc, page);
    if (changed) this.tellOnce(doc, "delete", PICTURE_WORDS.deleteTitle, PICTURE_WORDS.deleteNote);
  }

  /** Puts a JPEG in the place of the picked picture. */
  replacePicked(): void {
    const pick = this.pick;
    if (pick && this.attached) void this.replace(this.attached.doc, pick.page, pick.index);
  }

  private async replace(doc: number, page: number, index: number): Promise<void> {
    const picture = this.layerOf(doc)?.itemsOf(page).find((p) => p.index === index);
    if (!picture || !picture.can.replace) return;
    const changed = await this.host.ops.change(
      doc,
      "Replacing the picture",
      async (t, release) => {
        try {
          // The dialog of the system is open while this waits; the box with the bar is held back.
          const result = await this.api.replacePicture(doc, page, index, picture.token);
          release();
          if (!result) return false;
          const step = this.host.ops.snapshotStep(doc, "Replace picture", result.snapshot);
          if (step) t.history.push(step);
          this.host.announce("Picture replaced.");
          return true;
        } catch (e) {
          release();
          await this.failed(doc, e);
          return false;
        }
      },
      { held: true },
    );
    await this.refresh(doc, page);
    if (changed) this.tellOnce(doc, "replace", "How a picture is replaced", PICTURE_WORDS.replaceNote);
  }

  /** Says something the first time a kind of change is made in a document. */
  private tellOnce(doc: number, what: string, title: string, detail: string): void {
    const key = `${doc}:${what}`;
    if (this.told.has(key)) return;
    this.told.add(key);
    void this.host.notice({ title, detail, buttons: OK });
  }

  /** A request failed: a lost engine is the page tools' to deal with, anything else is told. */
  private async failed(doc: number, error: unknown): Promise<void> {
    const target = this.host.targetOf(doc);
    if (!target) return;
    const app = toAppError(error);
    if (isEngineLost(app)) {
      await this.host.lost(doc, app);
      return;
    }
    const text = describePictureError(app, target.name);
    await this.host.notice({ title: text.title, detail: text.detail, buttons: OK });
    // What the layer shows may not be what the page holds now.
    await this.load(doc, this.pick?.page ?? 0).catch(() => undefined);
  }
}
