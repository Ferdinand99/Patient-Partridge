// The continuous page view of one document.
//
// Every page gets a box of the right size from the start, so the scroll bar is correct at once.
// Only the pages near the viewport get a canvas, and only those are asked from the engine. Pages
// that scroll far away lose their canvas again, so memory stays flat however long the document is.
// One DocumentView is one document; the app keeps one per tab. A view that is not shown frees all
// its canvases and asks the engine for nothing, and remembers where the reader was.

import type { TextScript } from "../lib/scripts";
import type { Annotation, Tool } from "../lib/annotations";
import { type AppErrorLike, isEngineLost, toAppError } from "../lib/errors";
import { type Action, pageScrollDistance } from "./keys";
import {
  type Anchor,
  type Layout,
  type PageSizePt,
  anchorAt,
  bitmapSize,
  computeLayout,
  currentPage,
  scrollTopForAnchor,
  scrollTopForPage,
  visibleRange,
  type Range,
} from "./layout";
import { FormLayer, type FormEdit, type FormsApi } from "./forms";
import { AnnotationLayer, type AnnotLayerEvents } from "./annotlayer";
import type { DesignLayer, DesignTool } from "./designlayer";
import type { EditLayer } from "./editlayer";
import type { RedactLayer } from "./redactlayer";
import { PageOverlays, type CopyResult, type OverlayApi, type OverlayLimits, type PageLinkInfo } from "./overlays";
import { RenderScheduler, type RenderJob } from "./scheduler";
import type { SearchMatch } from "./search";
import type { Rect } from "./textlayer";
import { type ZoomMode, clampZoom, fitWidthZoom, stepZoom } from "./zoom";

export interface ViewerApi extends OverlayApi {
  render(doc: number, page: number, width: number, height: number): Promise<ArrayBuffer>;
  /** The annotations of a page. Without it the pages carry no annotation layer. */
  listAnnotations?(doc: number, page: number): Promise<Annotation[]>;
}

export interface ViewerEvents {
  onPageChange(page: number): void;
  onZoomChange(zoom: number, mode: ZoomMode): void;
  /** The engine was lost: the document cannot be drawn any more. */
  onFatal(error: AppErrorLike): void;
  /** The first page has been drawn. */
  onFirstPaint(): void;
  /** The reading position changed (scrolled or zoomed). Called often: the receiver should wait. */
  onViewChange?(): void;
  /** A link on a page was pressed. Nothing has been opened: the receiver decides what to do. */
  onLink?(link: PageLinkInfo, page: number): void;
  /** Text was selected, or the selection was cleared. */
  onSelectionChange?(hasSelection: boolean): void;
  /** The selection is final for now (the pointer was released): its text can be taken. */
  onSelectionSettled?(): void;
  /** A page has more text or more links than the document may keep; it has no text layer for now. */
  onTextLimit?(): void;
  /** The text of a page uses these scripts (see `scriptsIn`). */
  onScripts?(scripts: TextScript[]): void;
  /** A page has been drawn (the engine has asked for the fonts it needed for it). */
  onPageDrawn?(page: number): void;
  /** What the annotation layer of the pages reports: a box picked, a click, a stroke, a drag. */
  annotations?: AnnotLayerEvents;
}

/** Where the reader was: a page, how far down it, and the zoom (null means fit width). */
export interface ViewPosition {
  page: number;
  /** 0 at the top of the page, 1 at the bottom. */
  offset: number;
  zoom: number | null;
}

export interface ViewerOptions {
  /** Where to start. Without it the view starts at the top, fitted to the width. */
  start?: ViewPosition | null;
  /** Limits on the text kept for the document. For tests; the defaults are meant for the app. */
  limits?: Partial<OverlayLimits>;
  /**
   * Lets the reader fill in the form of the document, if it has one. `record` is given every change,
   * for undo and redo and for the mark that the document has changes that are not saved.
   */
  forms?: {
    api: FormsApi;
    record(edit: FormEdit): void;
    pending?(pending: boolean): void;
    /** A fill changed more than its field and it could not be taken back: the document counts as changed. */
    kept?(): void;
    /** The picture of a page is out of date after a change of a field (the side panel draws it again). */
    redrawn?(page: number): void;
  };
}

/**
 * What the form designer lets the view know: whether it holds changes it has not sent to the engine,
 * and how to send them. They count as form input that is not sent yet, so that a save, a print, a
 * page tool and a step back send them first, like the text typed in a field.
 */
export interface DesignHooks {
  pending(): boolean;
  flush(): Promise<void>;
}

export interface DocumentInfo {
  doc: number;
  pages: PageSizePt[];
}

interface Mounted {
  el: HTMLElement;
  canvas: HTMLCanvasElement;
  /** The bitmap size the page wants now. */
  wantKey: string;
  /** The bitmap size on the canvas, or null while the canvas is empty. */
  drawnKey: string | null;
  failedKey: string | null;
}

const WHEEL_ZOOM_THRESHOLD = 40;

/**
 * Most pages that have an element at once. A normal window shows a handful, and even at 10 % zoom on
 * a large screen it is a few dozen. A file made of thousands of one-point pages would otherwise have
 * hundreds of canvases and layers, each with the boxes and link buttons of its page. Pages beyond
 * the limit are left out, those farthest from the middle of the window first.
 */
export const MAX_MOUNTED_PAGES = 120;

export class DocumentView {
  readonly element: HTMLElement;
  private readonly sizer: HTMLElement;
  private readonly mounted = new Map<number, Mounted>();
  private readonly scheduler: RenderScheduler;
  private overlays: PageOverlays;
  /** True while a tool of the annotation bar that takes the pointer is picked (see `setAnnotationTool`). */
  private pointerTool = false;
  /** True while the pages of the document are being changed: the fields and the annotations wait. */
  private editsHeld = false;
  private forms: FormLayer | null;
  private annots: AnnotationLayer;
  /** The layer of the form designer, while the designer is on. */
  private design: DesignLayer | null = null;
  /** Makes the layer of the designer for a list of pages; asked again when the pages change. */
  private designMaker: ((pages: PageSizePt[]) => DesignLayer) | null = null;
  /** What the designer has not sent yet, and how to send it (see `setDesign`). */
  private designHooks: DesignHooks | null = null;
  /**
   * Turns the marking of regions to redact on or off. `make` builds its layer for a list of pages,
   * and is called again when the pages change (the new layer takes over the marks of the old one).
   */
  setRedacting(make: ((pages: PageSizePt[]) => RedactLayer) | null): void {
    if (this.destroyed) return;
    this.redact?.destroy();
    this.redactMaker = make;
    this.redact = make ? make(this.info.pages) : null;
    this.element.classList.toggle("viewer-redacting", make !== null);
    if (this.redact) {
      this.redact.setHeld(this.editsHeld);
      for (const [index, m] of this.mounted) this.redact.mount(index, m.el);
    }
  }

  /** The layer of redaction, while it is on. */
  get redactLayer(): RedactLayer | null {
    return this.redact;
  }

  /** The layer of the picture tools, while they are on. */
  private edit: EditLayer | null = null;
  private redact: RedactLayer | null = null;
  private redactMaker: ((pages: PageSizePt[]) => RedactLayer) | null = null;
  /** Makes the layer of the picture tools for a list of pages; asked again when the pages change. */
  private editMaker: ((pages: PageSizePt[]) => EditLayer) | null = null;
  /** How many times the picture of a page was asked to be drawn afresh (see `invalidatePage`). */
  private versions = new Map<number, number>();
  /** Those waiting for a page to be drawn (see `whenRedrawn`). */
  private redrawn = new Map<number, (() => void)[]>();
  private readonly resizeObserver?: ResizeObserver;
  private layout: Layout;
  private zoom = 1;
  private mode: ZoomMode = { kind: "fit-width" };
  private frame = 0;
  private lastPage = -1;
  /** Counts the times the list of pages was replaced. */
  private generation = 0;
  private wheelAccumulator = 0;
  private painted = false;
  private destroyed = false;
  private fatal = false;
  private active = true;
  private started = false;
  /** Where the reader was when the view was hidden, and how far to the side. */
  private hiddenAnchor: Anchor = { page: 0, fraction: 0 };
  private hiddenLeft = 0;

  constructor(
    private info: DocumentInfo,
    private readonly api: ViewerApi,
    private readonly events: ViewerEvents,
    private readonly options: ViewerOptions = {},
  ) {
    this.element = document.createElement("div");
    this.element.className = "viewer";
    this.element.tabIndex = 0;
    this.element.setAttribute("role", "document");
    this.sizer = document.createElement("div");
    this.sizer.className = "viewer-pages";
    this.element.append(this.sizer);

    this.layout = computeLayout(info.pages, this.zoom);
    this.scheduler = new RenderScheduler({
      concurrency: 2,
      run: (job) => this.renderJob(job),
      onError: (job, error) => this.renderFailed(job, error),
    });

    this.overlays = this.makeOverlays();
    this.forms = this.makeForms();
    this.forms?.start();
    this.annots = this.makeAnnots();

    this.element.addEventListener("scroll", this.onScroll, { passive: true });
    this.element.addEventListener("wheel", this.onWheel, { passive: false });
    if (typeof ResizeObserver !== "undefined") {
      this.resizeObserver = new ResizeObserver(() => this.onResize());
      this.resizeObserver.observe(this.element);
    }
    window.addEventListener("resize", this.onWindowResize);
  }

  /** The layers on top of the pages (selection, search matches, links) for the pages now in the view. */
  private makeOverlays(): PageOverlays {
    const { events, options, api } = this;
    return new PageOverlays(
      this.info.doc,
      this.info.pages,
      api,
      {
        element: this.element,
        pageElement: (page) => this.mounted.get(page)?.el ?? null,
        mountedPages: () => [...this.mounted.keys()],
        scrollToRect: (page, rect) => this.scrollToRect(page, rect),
      },
      {
        onLink: (link, page) => events.onLink?.(link, page),
        onSelectionChange: (has) => events.onSelectionChange?.(has),
        onSelectionSettled: () => events.onSelectionSettled?.(),
        onTextLimit: () => events.onTextLimit?.(),
        onScripts: (scripts) => events.onScripts?.(scripts),
      },
      options.limits,
    );
  }

  /** The layer of the form fields for the pages now in the view, or none when the view has no form support. */
  private makeForms(): FormLayer | null {
    const { options } = this;
    if (!options.forms) return null;
    return new FormLayer(this.info.doc, this.info.pages, options.forms.api, this.element, {
      onEdit: (edit) => options.forms?.record(edit),
      onRedraw: (page) => {
        this.invalidatePage(page);
        options.forms?.redrawn?.(page);
      },
      onPending: (pending) => options.forms?.pending?.(pending),
      onKept: () => options.forms?.kept?.(),
      onLost: (error) => this.engineLost(toAppError(error)),
    });
  }

  /**
   * Lets the fields of the form and the annotations wait while the pages of the document are being
   * changed, or go on. Text typed in a field and not sent yet is sent first.
   */
  holdEdits(held: boolean): void {
    this.editsHeld = held;
    if (this.destroyed) return;
    this.forms?.hold(held);
    this.annots.setHeld(held);
    this.design?.setHeld(held);
    this.edit?.setHeld(held);
    this.redact?.setHeld(held);
  }

  /**
   * Turns the form designer on or off. `make` builds its layer for a list of pages, and is called
   * again when the pages change (the new layer takes over the pick and the tool of the old one). While
   * the designer is on the fields of the form are not filled in: their controls are out of the way.
   */
  setDesign(make: ((pages: PageSizePt[]) => DesignLayer) | null, hooks: DesignHooks | null = null): void {
    if (this.destroyed) return;
    this.design?.destroy();
    this.designMaker = make;
    this.designHooks = make ? hooks : null;
    this.design = make ? make(this.info.pages) : null;
    this.element.classList.toggle("viewer-designing", make !== null);
    this.overlays.setSuspended(this.suspendsText());
    if (this.design) {
      this.design.setHeld(this.editsHeld);
      for (const [index, m] of this.mounted) this.design.mount(index, m.el);
    }
  }

  /** The layer of the designer, while it is on. */
  get designLayer(): DesignLayer | null {
    return this.design;
  }

  /**
   * Turns the picture tools on or off. `make` builds their layer for a list of pages, and is called
   * again when the pages change (the new layer takes over the hold of the old one).
   */
  setEditing(make: ((pages: PageSizePt[]) => EditLayer) | null): void {
    if (this.destroyed) return;
    this.edit?.destroy();
    this.editMaker = make;
    this.edit = make ? make(this.info.pages) : null;
    this.element.classList.toggle("viewer-editing", make !== null);
    if (this.edit) {
      this.edit.setHeld(this.editsHeld);
      for (const [index, m] of this.mounted) this.edit.mount(index, m.el);
    }
  }

  /** The layer of the picture tools, while they are on. */
  get editLayer(): EditLayer | null {
    return this.edit;
  }

  /**
   * The tool of the designer. A tool that places a field takes the pointer, so the selection of
   * text, which also takes it, steps aside while it is picked.
   */
  setDesignTool(tool: DesignTool): void {
    this.design?.setTool(tool);
    this.overlays.setSuspended(this.suspendsText());
  }

  /** True while a tool of the annotation bar or of the designer has the pointer. */
  private suspendsText(): boolean {
    return this.pointerTool || (this.design !== null && this.design.currentTool !== "select");
  }

  /** The layer of the annotations for the pages now in the view. */
  private makeAnnots(): AnnotationLayer {
    const { events, api } = this;
    const doc = this.info.doc;
    const listAnnotations = api.listAnnotations?.bind(api);
    return new AnnotationLayer(
      this.info.pages,
      listAnnotations ? (page) => listAnnotations(doc, page) : null,
      events.annotations ?? {
        onSelect() {},
        onPlace() {},
        onStroke() {},
        onMove() {},
        onEdit() {},
      },
    );
  }

  /**
   * The pages of the document changed (some were deleted, moved, turned, cropped or added): lays
   * the view out again for the new list. What was drawn, selected or found on the old pages, and
   * the text kept for them, is dropped, because page numbers now mean other pages. The view goes
   * to page `show` of the new list, or stays near the page number it was at.
   */
  replacePages(pages: PageSizePt[], show?: number): void {
    if (this.destroyed) return;
    // A picture that is on its way for the old page of a number must not be taken for the new page
    // of that number, which may have the same size: the generation is part of what a render is for.
    this.generation += 1;
    const had = this.started && this.pageCount > 0 ? Math.max(0, this.lastPage) : 0;
    this.scheduler.setWanted([]);
    for (const index of [...this.mounted.keys()]) this.unmount(index);
    this.overlays.destroy();
    // The layers of the fields and of the annotations know their pages by number, and number their
    // boxes by place on the page: they are made again for the new list, and what they held for the
    // old pages (a field with typed text, a picked annotation, a list of annotations) goes. The code
    // that changed the pages has sent typed text and waited for the changes of the form before it
    // asked for the change (see `flushForms`).
    const replacedForms = this.forms;
    replacedForms?.retire(null);
    replacedForms?.destroy();
    const replaced = this.annots;
    replaced.destroy();
    this.versions = new Map();
    const waiting = [...this.redrawn.values()].flat();
    this.redrawn = new Map();
    for (const done of waiting) done();
    this.info = { doc: this.info.doc, pages };
    this.overlays = this.makeOverlays();
    this.forms = this.makeForms();
    this.forms?.start();
    replacedForms?.retire(this.forms);
    this.annots = this.makeAnnots();
    this.annots.inherit(replaced);
    this.forms?.hold(this.editsHeld);
    this.annots.setHeld(this.editsHeld);
    const replacedDesign = this.design;
    replacedDesign?.destroy();
    this.design = this.designMaker ? this.designMaker(pages) : null;
    if (replacedDesign && this.design) this.design.inherit(replacedDesign);
    const replacedEdit = this.edit;
    replacedEdit?.destroy();
    this.edit = this.editMaker ? this.editMaker(pages) : null;
    if (replacedEdit && this.edit) this.edit.inherit(replacedEdit);
    this.edit?.setHeld(this.editsHeld);
    const replacedRedact = this.redact;
    replacedRedact?.destroy();
    this.redact = this.redactMaker ? this.redactMaker(pages) : null;
    if (replacedRedact && this.redact) this.redact.inherit(replacedRedact);
    this.redact?.setHeld(this.editsHeld);
    this.design?.setHeld(this.editsHeld);
    this.overlays.setSuspended(this.suspendsText());
    this.lastPage = -1;
    const page = pages.length === 0 ? 0 : Math.min(Math.max(0, show ?? had), pages.length - 1);
    this.hiddenAnchor = { page, fraction: 0 };
    this.layout = computeLayout(pages, this.zoom);
    // A view that was not laid out yet, or is behind another tab, lays out when it is shown.
    if (!this.started || !this.active) return;
    this.applyMode();
    this.relayout({ page, fraction: 0 });
  }

  get pageCount(): number {
    return this.info.pages.length;
  }

  get currentPageIndex(): number {
    return Math.max(0, this.lastPage);
  }

  get zoomValue(): number {
    return this.zoom;
  }

  get zoomMode(): ZoomMode {
    return this.mode;
  }

  /** Call once the element is in the page, so its size is known. */
  start(): void {
    this.started = true;
    const start = this.options.start;
    if (start && this.pageCount > 0) {
      this.mode = start.zoom === null ? { kind: "fit-width" } : { kind: "custom", zoom: clampZoom(start.zoom) };
      this.applyMode();
      const page = Math.min(Math.max(0, Math.floor(start.page)), this.pageCount - 1);
      const offset = Number.isFinite(start.offset) ? Math.min(Math.max(start.offset, 0), 1) : 0;
      // The first pages asked from the engine are the ones at the saved place, not page 1.
      this.relayout({ page, fraction: offset });
    } else {
      this.applyMode();
      this.relayout();
    }
    this.element.focus({ preventScroll: true });
  }

  get isActive(): boolean {
    return this.active;
  }

  /** True once the first page has been drawn. */
  get hasPainted(): boolean {
    return this.painted;
  }

  /** True once the pages have been laid out (a view opened behind another waits until shown). */
  get hasStarted(): boolean {
    return this.started;
  }

  /** The reading position, to be saved and restored later. */
  getPosition(): ViewPosition {
    if (!this.started) {
      return this.options.start ?? { page: 0, offset: 0, zoom: null };
    }
    let anchor = this.active ? anchorAt(this.layout, this.element.scrollTop) : this.hiddenAnchor;
    // The gap between two pages belongs to the page below it.
    if (anchor.fraction >= 1 && anchor.page + 1 < this.pageCount) {
      anchor = { page: anchor.page + 1, fraction: 0 };
    }
    return {
      page: anchor.page,
      offset: Math.min(Math.max(anchor.fraction, 0), 1),
      zoom: this.mode.kind === "fit-width" ? null : this.zoom,
    };
  }

  /**
   * Shows or hides the view (a tab comes to the front or goes behind). A hidden view gives up its
   * canvases and asks the engine for nothing; when it is shown again it comes back where it was.
   */
  setActive(active: boolean): void {
    if (this.destroyed || active === this.active) return;
    this.active = active;
    if (!active) {
      if (this.started) {
        this.hiddenAnchor = anchorAt(this.layout, this.element.scrollTop);
        this.hiddenLeft = this.element.scrollLeft;
        this.scheduler.setWanted([]);
        for (const index of [...this.mounted.keys()]) this.unmount(index);
        this.overlays.releaseText();
      }
      this.element.hidden = true;
      return;
    }
    this.element.hidden = false;
    if (!this.started) {
      this.start();
      return;
    }
    this.applyMode();
    this.relayout(this.hiddenAnchor);
    this.element.scrollLeft = this.hiddenLeft;
    this.element.focus({ preventScroll: true });
  }

  destroy(): void {
    this.destroyed = true;
    this.scheduler.stop();
    cancelAnimationFrame(this.frame);
    this.resizeObserver?.disconnect();
    window.removeEventListener("resize", this.onWindowResize);
    this.edit?.destroy();
    this.redact?.destroy();
    this.design?.destroy();
    this.forms?.destroy();
    for (const index of [...this.mounted.keys()]) this.unmount(index);
    this.overlays.destroy();
    this.annots.destroy();
    this.element.remove();
  }

  // ---- commands ------------------------------------------------------------

  goToPage(index: number): void {
    if (this.pageCount === 0) return;
    this.element.scrollTop = scrollTopForPage(this.layout, index);
    this.refresh();
  }

  setZoom(zoom: number): void {
    this.mode = { kind: "custom", zoom: clampZoom(zoom) };
    this.applyMode();
    this.relayout();
  }

  setFitWidth(): void {
    this.mode = { kind: "fit-width" };
    this.applyMode();
    this.relayout();
  }

  stepZoom(direction: 1 | -1): void {
    this.setZoom(stepZoom(this.zoom, direction));
  }

  /** Runs a keyboard action that belongs to the viewer. Returns true when it was handled here. */
  handleAction(action: Action): boolean {
    const el = this.element;
    switch (action.type) {
      case "scroll-by":
        el.scrollLeft += action.x;
        el.scrollTop += action.y;
        return true;
      case "scroll-page":
        el.scrollTop += action.direction * pageScrollDistance(el.clientHeight);
        return true;
      case "go-first":
        el.scrollTop = 0;
        return true;
      case "go-last":
        el.scrollTop = this.layout.totalHeight;
        return true;
      case "zoom-in":
        this.stepZoom(1);
        return true;
      case "zoom-out":
        this.stepZoom(-1);
        return true;
      case "zoom-fit-width":
        this.setFitWidth();
        return true;
      case "zoom-actual":
        this.setZoom(1);
        return true;
      default:
        return false;
    }
  }

  // ---- selection, search and links -------------------------------------------

  get hasSelection(): boolean {
    return this.overlays.hasSelection;
  }

  selectAll(): void {
    this.overlays.selectAll();
  }

  clearSelection(): void {
    this.overlays.clearSelection();
  }

  /** The size of a page in points. */
  pageSizeOf(index: number): PageSizePt {
    return this.info.pages[Math.min(Math.max(index, 0), Math.max(0, this.pageCount - 1))];
  }

  /** The annotations of the pages, and the tool that works on them. */
  get annotationLayer(): AnnotationLayer {
    return this.annots;
  }

  /**
   * The tool of the annotation bar. The pen, the note and the stamp work on the page with the
   * pointer, so the selection of text, which also takes the pointer, steps aside while they do.
   */
  setAnnotationTool(tool: Tool): void {
    this.annots.setTool(tool);
    this.pointerTool = tool === "pen" || tool === "note" || tool === "stamp";
    this.overlays.setSuspended(this.suspendsText());
  }

  /** The selected stretches of text, page by page: characters `start..end` of the page text. */
  selectedRanges(): Promise<{ ranges: { page: number; start: number; end: number }[]; truncated: boolean }> {
    return this.overlays.selectedRanges();
  }

  /**
   * Draws a page afresh (after an annotation was added, changed or taken away) and asks for the
   * list of its annotations again. A picture that was on its way when this was called is dropped.
   */
  invalidatePage(index: number): void {
    if (this.destroyed || index < 0 || index >= this.pageCount) return;
    this.versions.set(index, (this.versions.get(index) ?? 0) + 1);
    const m = this.mounted.get(index);
    if (m) {
      m.drawnKey = null;
      m.failedKey = null;
      m.el.classList.remove("viewer-page-failed");
    }
    void this.annots.reload(index);
    this.refresh();
  }

  /**
   * Resolves after the next time the picture of a page is drawn, or after `timeoutMs` when it is not
   * (the page scrolled away, the engine is slow). For something that must stay on screen until the
   * page shows what it stands for.
   */
  whenRedrawn(index: number, timeoutMs = 1500): Promise<void> {
    return new Promise((resolve) => {
      if (this.destroyed || !this.mounted.has(index)) {
        resolve();
        return;
      }
      const timer = setTimeout(done, timeoutMs);
      function done(): void {
        clearTimeout(timer);
        resolve();
      }
      const list = this.redrawn.get(index) ?? [];
      list.push(done);
      this.redrawn.set(index, list);
    });
  }

  /** The page in the middle of the window, and the point of it that is in the middle. */
  centreOfView(): { page: number; x: number; y: number } | null {
    if (this.pageCount === 0 || !this.active) return null;
    const view = this.element.getBoundingClientRect();
    const cx = view.left + view.width / 2;
    const cy = view.top + view.height / 2;
    let best: { page: number; distance: number } | null = null;
    for (const [index, m] of this.mounted) {
      const r = m.el.getBoundingClientRect();
      const distance = cy < r.top ? r.top - cy : cy > r.bottom ? cy - r.bottom : 0;
      if (!best || distance < best.distance) best = { page: index, distance };
    }
    if (!best) return null;
    const r = (this.mounted.get(best.page) as Mounted).el.getBoundingClientRect();
    const size = this.info.pages[best.page];
    const clamp = (v: number, side: number) => Math.min(Math.max(v, 0), side);
    return {
      page: best.page,
      x: clamp(((cx - r.left) / (r.width || 1)) * size.width, size.width),
      y: clamp(((cy - r.top) / (r.height || 1)) * size.height, size.height),
    };
  }

  /** The selected text from the pages that are loaded, and the pages that are not. */
  selectedText(): { text: string; missing: number[]; cut: number } {
    return this.overlays.selectedText();
  }

  /** The selected text for a Copy, loading the pages it still lacks, and what it could not do. */
  loadSelectedText(onProgress?: (done: number, total: number) => void): Promise<CopyResult> {
    return this.overlays.loadSelectedText(onProgress);
  }

  /** How many characters of page text the document keeps now. For tests and for diagnostics. */
  get keptTextChars(): number {
    return this.overlays.keptTextChars;
  }

  /** Marks search matches on the pages. `current` is the one picked out. */
  setFind(matches: ReadonlyMap<number, readonly [number, number][]>, current: SearchMatch | null): void {
    this.overlays.setFind(matches, current);
  }

  clearFind(): void {
    this.overlays.clearFind();
  }

  /** Scrolls so that a match is in view. */
  revealMatch(match: SearchMatch): Promise<void> {
    return this.overlays.revealMatch(match);
  }

  /** Scrolls so that a box of a page (in points from its top left) is in view. */
  private scrollToRect(page: number, rect: Rect): void {
    if (!this.active || page < 0 || page >= this.pageCount) return;
    const size = this.info.pages[page];
    const w = size.width || 1;
    const h = size.height || 1;
    const top = this.layout.tops[page] + (rect.top / h) * this.layout.heights[page];
    const bottom = this.layout.tops[page] + (rect.bottom / h) * this.layout.heights[page];
    const containerWidth = Math.max(this.layout.contentWidth, this.element.clientWidth);
    const pageLeft = Math.round((containerWidth - this.layout.widths[page]) / 2);
    const left = pageLeft + (rect.left / w) * this.layout.widths[page];
    const right = pageLeft + (rect.right / w) * this.layout.widths[page];
    const el = this.element;
    const edge = 48;
    if (top < el.scrollTop + edge || bottom > el.scrollTop + el.clientHeight - edge) {
      el.scrollTop = Math.max(0, Math.round(top - el.clientHeight / 3));
    }
    if (left < el.scrollLeft + edge || right > el.scrollLeft + el.clientWidth - edge) {
      el.scrollLeft = Math.max(0, Math.round(left - el.clientWidth / 3));
    }
    this.refresh();
  }

  // ---- layout --------------------------------------------------------------

  private widestPagePt(): number {
    let widest = 0;
    for (const page of this.info.pages) widest = Math.max(widest, page.width);
    return widest;
  }

  /** Sets `zoom` from the zoom mode. */
  private applyMode(): void {
    if (this.mode.kind === "fit-width") {
      // The vertical scroll bar takes room away from the pages; clientWidth already excludes it.
      this.zoom = fitWidthZoom(this.widestPagePt(), this.element.clientWidth);
    } else {
      this.zoom = this.mode.zoom;
    }
  }

  /** Lays the pages out again at the current zoom, keeping the reading position (or going to `place`). */
  private relayout(place?: Anchor): void {
    const anchor: Anchor = place ?? anchorAt(this.layout, this.element.scrollTop);
    this.layout = computeLayout(this.info.pages, this.zoom);
    this.sizer.style.height = `${this.layout.totalHeight}px`;
    this.sizer.style.width = `${Math.max(this.layout.contentWidth, this.element.clientWidth)}px`;
    for (const [index, m] of this.mounted) this.placePage(index, m);
    this.element.scrollTop = scrollTopForAnchor(this.layout, anchor);
    this.events.onZoomChange(this.zoom, this.mode);
    this.refresh();
  }

  private placePage(index: number, m: Mounted): void {
    const width = this.layout.widths[index];
    const containerWidth = Math.max(this.layout.contentWidth, this.element.clientWidth);
    m.el.style.top = `${this.layout.tops[index]}px`;
    m.el.style.left = `${Math.round((containerWidth - width) / 2)}px`;
    m.el.style.width = `${width}px`;
    m.el.style.height = `${this.layout.heights[index]}px`;
  }

  private onScroll = (): void => {
    this.scheduleRefresh();
  };

  private onResize(): void {
    // A hidden view has no size; fitting to it would shrink the pages to nothing.
    if (this.destroyed || !this.active) return;
    if (this.mode.kind === "fit-width") {
      const before = this.zoom;
      this.applyMode();
      if (this.zoom !== before) {
        this.relayout();
        return;
      }
    }
    this.sizer.style.width = `${Math.max(this.layout.contentWidth, this.element.clientWidth)}px`;
    for (const [index, m] of this.mounted) this.placePage(index, m);
    this.scheduleRefresh();
  }

  /** The pixel ratio can change when the window moves to another screen. */
  private onWindowResize = (): void => {
    this.scheduleRefresh();
  };

  private onWheel = (e: WheelEvent): void => {
    if (!(e.ctrlKey || e.metaKey)) return;
    e.preventDefault();
    this.wheelAccumulator += e.deltaY;
    if (Math.abs(this.wheelAccumulator) >= WHEEL_ZOOM_THRESHOLD) {
      this.stepZoom(this.wheelAccumulator < 0 ? 1 : -1);
      this.wheelAccumulator = 0;
    }
  };

  // ---- pages ---------------------------------------------------------------

  private scheduleRefresh(): void {
    if (this.frame || this.destroyed || !this.active) return;
    this.frame = requestAnimationFrame(() => {
      this.frame = 0;
      this.refresh();
    });
  }

  /** Mounts the pages near the viewport, unmounts the others, and queues what needs drawing. */
  private refresh(): void {
    if (this.destroyed || !this.active) return;
    const top = this.element.scrollTop;
    const height = this.element.clientHeight;
    // Keep one viewport of pages above and below ready, so a scroll rarely shows an empty page.
    const wide = visibleRange(this.layout, top, height, height);
    const range = wide ? this.nearestPages(wide, top + height / 2) : null;

    for (const index of [...this.mounted.keys()]) {
      if (!range || index < range.first || index > range.last) this.unmount(index);
    }

    const dpr = typeof window !== "undefined" ? window.devicePixelRatio || 1 : 1;
    const jobs: { job: RenderJob; distance: number }[] = [];
    const center = top + height / 2;
    if (range) {
      for (let index = range.first; index <= range.last; index++) {
        const m = this.mounted.get(index) ?? this.mount(index);
        const size = bitmapSize(this.info.pages[index], this.zoom, dpr);
        const key = `${this.generation}:${index}:${size.width}x${size.height}:${this.versions.get(index) ?? 0}`;
        m.wantKey = key;
        if (m.drawnKey === key || m.failedKey === key) continue;
        const pageCenter = this.layout.tops[index] + this.layout.heights[index] / 2;
        jobs.push({
          job: { key, page: index, width: size.width, height: size.height },
          distance: Math.abs(pageCenter - center),
        });
      }
    }
    jobs.sort((a, b) => a.distance - b.distance);
    this.scheduler.setWanted(jobs.map((j) => j.job));

    const page = this.pageCount === 0 ? 0 : currentPage(this.layout, top, height);
    if (page !== this.lastPage) {
      this.lastPage = page;
      this.events.onPageChange(page);
    }
    this.events.onViewChange?.();
  }

  /** At most `MAX_MOUNTED_PAGES` of the pages in `range`: the ones nearest to the middle of the window. */
  private nearestPages(range: Range, middle: number): Range {
    const count = range.last - range.first + 1;
    if (count <= MAX_MOUNTED_PAGES) return range;
    const centre = anchorAt(this.layout, middle).page;
    const first = Math.min(
      Math.max(centre - Math.floor(MAX_MOUNTED_PAGES / 2), range.first),
      range.last - MAX_MOUNTED_PAGES + 1,
    );
    return { first, last: first + MAX_MOUNTED_PAGES - 1 };
  }

  private mount(index: number): Mounted {
    const el = document.createElement("div");
    el.className = "viewer-page";
    el.dataset.page = String(index);
    const canvas = document.createElement("canvas");
    canvas.className = "viewer-canvas";
    el.append(canvas);
    // In page order, so that the Tab key walks the fields of the pages in reading order.
    const after = [...this.mounted.keys()].filter((i) => i > index).sort((a, b) => a - b)[0];
    const next = after === undefined ? null : (this.mounted.get(after)?.el ?? null);
    if (next) this.sizer.insertBefore(el, next);
    else this.sizer.append(el);
    const m: Mounted = { el, canvas, wantKey: "", drawnKey: null, failedKey: null };
    this.mounted.set(index, m);
    this.placePage(index, m);
    this.overlays.mount(index, el);
    this.forms?.mount(index, el);
    this.annots.mount(index, el);
    this.design?.mount(index, el);
    this.edit?.mount(index, el);
    this.redact?.mount(index, el);
    return m;
  }

  private unmount(index: number): void {
    const m = this.mounted.get(index);
    if (!m) return;
    // Shrinking the canvas frees its bitmap right away instead of when the garbage collector runs.
    m.canvas.width = 0;
    m.canvas.height = 0;
    this.forms?.unmount(index);
    this.overlays.unmount(index);
    this.annots.unmount(index);
    this.design?.unmount(index);
    this.edit?.unmount(index);
    this.redact?.unmount(index);
    m.el.remove();
    this.mounted.delete(index);
  }

  /**
   * Sends what was typed in a field of the form that was not left, and waits until every change of
   * the form is made. Call it before anything that looks at the document.
   */
  async flushForms(): Promise<void> {
    await (this.forms?.flush() ?? Promise.resolve());
    await this.designHooks?.flush();
  }

  /** True while a field of the form holds text that is not in the document yet. */
  get hasPendingFormInput(): boolean {
    return (this.forms?.hasPendingInput ?? false) || (this.designHooks?.pending() ?? false);
  }

  /** The fields that hold text the document did not accept: where they are and what they are called. */
  get refusedFormFields(): { page: number; index: number; label: string }[] {
    return this.forms?.refusedFields ?? [];
  }

  /** Scrolls to a field of the form and puts the focus in it. */
  revealFormField(page: number, index: number): void {
    this.goToPage(page);
    this.forms?.reveal(page, index);
  }

  private async renderJob(job: RenderJob): Promise<void> {
    if (this.destroyed) return;
    const buffer = await this.api.render(this.info.doc, job.page, job.width, job.height);
    const m = this.mounted.get(job.page);
    // The page scrolled away or changed size while the engine was drawing: drop the result.
    if (this.destroyed || !m || m.wantKey !== job.key) return;
    if (buffer.byteLength !== job.width * job.height * 4) {
      throw { code: "render_failed", message: "The engine returned a bitmap of the wrong size." };
    }
    const ctx = m.canvas.getContext("2d");
    if (!ctx) throw { code: "internal", message: "The canvas is not available." };
    m.canvas.width = job.width;
    m.canvas.height = job.height;
    ctx.putImageData(new ImageData(new Uint8ClampedArray(buffer), job.width, job.height), 0, 0);
    m.drawnKey = job.key;
    m.el.classList.remove("viewer-page-failed");
    const waiting = this.redrawn.get(job.page);
    if (waiting) {
      this.redrawn.delete(job.page);
      for (const done of waiting) done();
    }
    // Text and links come after the picture, so they never delay the page the reader waits for.
    this.overlays.pageDrawn(job.page);
    this.forms?.pageDrawn(job.page);
    this.annots.pageDrawn(job.page);
    this.events.onPageDrawn?.(job.page);
    if (!this.painted) {
      this.painted = true;
      this.events.onFirstPaint();
    }
  }

  /** The engine of the document was lost: the window is told once, and the view stops drawing. */
  private engineLost(error: AppErrorLike): void {
    if (this.destroyed || this.fatal) return;
    this.fatal = true;
    this.scheduler.stop();
    this.events.onFatal(error);
  }

  /** True while a field of the form holds text that the engine did not take. */
  get hasRefusedFormInput(): boolean {
    return this.forms?.hasRefusedInput ?? false;
  }

  private renderFailed(job: RenderJob, error: unknown): void {
    if (this.destroyed) return;
    const appError = toAppError(error);
    if (isEngineLost(appError)) {
      this.engineLost(appError);
      return;
    }
    // One page failed to draw. Say so on that page and carry on with the rest.
    const m = this.mounted.get(job.page);
    if (m && m.wantKey === job.key) {
      m.failedKey = job.key;
      m.el.classList.add("viewer-page-failed");
      m.el.dataset.error =
        appError.code === "source_changed"
          ? "The file was changed after it was opened, so this page was not drawn. Close the tab and open the file again."
          : appError.code === "source_unreadable"
            ? "A part of the file could not be read after it was opened, so this page was not drawn: it could be missing content. Close the tab and open the file again."
            : "This page could not be drawn.";
    }
  }
}
