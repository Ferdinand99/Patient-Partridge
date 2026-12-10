// The app: the tab strip, the toolbar, opening files, and showing one document at a time.
// Anything that touches the outside world (the engine, the file dialog, the window title, the
// storage) comes in through `AppDeps`, so tests can run the whole flow with fakes.

import type { CertSignApi, OpenedDocument, OutlineEntry, SavedFile, SavedPosition, ScrubApi } from "../lib/api";
import { askScrub, scrubSummary, STAYS_ACTIVE } from "./scrubdialog";
import { FLATTEN_STAYS_ACTIVE, flatCopyName } from "./flattendialog";
import { CERT_WORDS, type SignedFile } from "../lib/certsign";
import type { SignaturesInfo, StaleReason } from "../lib/signatures";
import { PALETTE, PEN_WIDTHS, type Annotation, type Tool } from "../lib/annotations";
import { describeError, fileNameOf, isEngineLost, toAppError, type AppErrorLike } from "../lib/errors";
import { classifyUri, visibleAddress } from "../lib/linkPolicy";
import { parsePageInput } from "../lib/pageInput";
import { describeFontScripts } from "../lib/scripts";
import { MAX_OPEN_AT_ONCE, MAX_TABS, pickSessionTabs, wantedPdfPaths, type SessionTabs } from "../lib/paths";
import {
  THEME_CHOICES,
  applyTheme,
  loadTheme,
  parseTheme,
  saveTheme,
  type StorageLike,
} from "../lib/theme";
import type { FormEdit, FormFieldInfo, FormInfo, FormValueIn, FormsApi } from "../viewer/forms";
import { actionForKey } from "../viewer/keys";
import type { CopyResult, PageLinkInfo } from "../viewer/overlays";
import { DocumentView, type ViewPosition, type ViewerOptions } from "../viewer/viewer";
import type { PageSizePt } from "../viewer/layout";
import { zoomLabel, type ZoomMode } from "../viewer/zoom";
import { FindBar } from "./find";
import type { PageToolsApi } from "../lib/pagesapi";
import { describePageError } from "../lib/pageerrors";
import { PICTURE_WORDS, type SavedBody, type SavedPicture } from "../lib/signpicture";
import { PageOps, REFUSED_FIELD_CODE, type PageHost } from "./pageops";
import { PagePanel, type PagePanelHost } from "./pagepanel";
import { Annotator, CLEAN_REFUSALS, annotationNotice, type AnnotatorApi } from "./annotator";
import {
  askSignaturePicture,
  decodeImage,
  encodePng,
  measureTyped,
  scaleImage,
  type PictureTools,
} from "./signpicture";
import { AnnotBar } from "./annotbar";
import { askCertificateSignature } from "./certsign";
import { DesignBar } from "./designbar";
import { PictureBar } from "./picturebar";
import { RedactBar } from "./redactbar";
import { Redactor } from "./redactor";
import { charRects, hitBoxes, type RedactApi } from "../lib/redact";
import { PictureEditor } from "./picturetools";
import type { PictureToolsApi } from "../lib/edit";
import { FormDesigner } from "./formdesigner";
import { EditHistory, type Edit } from "./history";
import { MenuController } from "./menu";
import {
  PrintJob,
  encodeJpeg,
  showPrintDialog,
  showPrintProgress,
  type PrintDeps,
} from "./print";
import { showNotice } from "./notice";
import { SignaturePanel } from "./signatures";
import { Sidebar, type SidebarDocument } from "./sidebar";
import { TabStrip } from "./tabs";

export interface AppDeps {
  api: {
    open(path: string, password?: string): Promise<OpenedDocument>;
    render(doc: number, page: number, width: number, height: number): Promise<ArrayBuffer>;
    close(doc: number): Promise<void>;
    setPosition(path: string, position: SavedPosition): Promise<void>;
    clearPositions(): Promise<void>;
    getReopenTabs(): Promise<boolean>;
    setReopenTabs(enabled: boolean): Promise<void>;
    saveSession(paths: string[], active: number | null, failed: string[]): Promise<void>;
    getOutline(doc: number): Promise<OutlineEntry[]>;
    getPageText(doc: number, page: number): Promise<{ text: string; rects: number[] }>;
    getPageLinks(doc: number, page: number): Promise<PageLinkInfo[]>;
    /** The digital signatures of a document, checked by its engine. */
    getSignatures?(doc: number): Promise<SignaturesInfo>;
    searchPage(doc: number, page: number, query: string): Promise<[number, number][]>;
    /** The form of a document, if the app can fill in forms (the three go together). */
    formInfo?(doc: number): Promise<FormInfo>;
    getFormFields?(doc: number, page: number): Promise<FormFieldInfo[]>;
    setFormField?(
      doc: number,
      page: number,
      index: number,
      name: string,
      value: FormValueIn,
    ): Promise<FormFieldInfo[]>;
    openLink(doc: number, url: string): Promise<void>;
    /** The signatures kept for later on this computer (the five go together). Without them nothing is kept. */
    listSignatureMarks?(): Promise<SavedPicture[]>;
    addSignatureMark?(name: string, mark: SavedBody): Promise<SavedPicture>;
    renameSignatureMark?(id: string, name: string): Promise<SavedPicture>;
    deleteSignatureMark?(id: string): Promise<void>;
    clearSignatureMarks?(): Promise<void>;
    /** The scripts the engine of a document had no font for when PDFium asked. */
    missedFonts?(doc: number): Promise<string[]>;
    /** Whether the engine of a document holds its whole file in memory (from the first change on). */
    pinState?(doc: number): Promise<boolean>;
    measureMode(): Promise<boolean>;
    measureReport(openMs: number, firstPageMs: number, pages: number): Promise<void>;
    setDirty(doc: number, dirty: boolean): Promise<void>;
    save(doc: number, overwriteChanged: boolean, allowSigned: boolean): Promise<SavedFile>;
    saveAs(doc: number, allowSigned: boolean): Promise<SavedFile | null>;
    quitApp(): Promise<void>;
    stayOpen(): Promise<void>;
  } & Partial<AnnotatorApi> &
    Partial<CertSignApi> &
    Partial<ScrubApi> & {
      /** The annotations of a page. Without it, and without the other annotation calls, the annotation bar is off. */
      listAnnotations?(doc: number, page: number): Promise<Annotation[]>;
    };
  /** The picture tools (move, resize, replace and delete a picture). Without it the button is not shown. */
  edit?: PictureToolsApi;
  /** The redaction of whole objects. Without it the button is not shown. */
  redact?: RedactApi;
  /** Shows the file dialog. Resolves with the chosen paths, or an empty list when cancelled. */
  pickFiles(): Promise<string[]>;
  setWindowTitle(title: string): void;
  now(): number;
  /** Where the colour theme choice is kept. Without it the choice lasts until the app closes. */
  storage?: StorageLike | null;
  /** How long the reader must rest before the position is saved, in milliseconds. */
  positionDelayMs?: number;
  /** How long the thumbnail list must rest before thumbnails are asked for, in milliseconds. */
  thumbSettleMs?: number;
  /** How long typing in the find box must rest before the search starts, in milliseconds. */
  findDebounceMs?: number;
  /** What printing needs besides the engine. Without it the browser's own functions are used. */
  print?: Partial<Omit<PrintDeps, "render">>;
  /**
   * How long the question before a link is opened cannot be answered with its primary button, in
   * milliseconds. Default: LINK_ANSWER_DELAY_MS.
   */
  linkAnswerDelayMs?: number;
  /**
   * How long a tab of the last session may take to open at the start, in milliseconds. Default:
   * SESSION_OPEN_LIMIT_MS.
   */
  sessionOpenLimitMs?: number;
  /** How long after a document is shown its signatures are asked for, in milliseconds. Default: 1200. */
  signaturesDelayMs?: number;
  /** Limits on the text kept for each document. For tests; the defaults are meant for the app. */
  viewLimits?: ViewerOptions["limits"];
  /** How the box for a picture of a signature reads and writes images and measures a typed name. For tests. */
  pictureTools?: Partial<Pick<PictureTools, "decode" | "encodePng" | "scale" | "measure">>;
  /** The page tools (delete, move, turn, crop, insert, copy out). Without it the page panel only shows the pages. */
  pages?: PageToolsApi;
  /** How long a page tool may work before the box with the bar shows, in milliseconds. For tests. */
  pageBusyDelayMs?: number;
  /**
   * How long a close, a quit, a save or a print waits for a page tool that is changing the document
   * before it asks what to do, in milliseconds. Default: CHANGE_GRACE_MS. For tests.
   */
  changeGraceMs?: number;
}

interface Tab {
  id: number;
  doc: number;
  path: string;
  name: string;
  /** What was changed in the document since it was opened, and whether it is saved. */
  history: EditHistory;
  /** What the app process was last told about unsaved changes of this document. */
  dirtyTold: boolean;
  /** Set while the document is being saved; resolves with the answer of that save. */
  saving: Promise<boolean> | null;
  /** The revision of the document when the running save began. */
  savingFrom: number;
  view: DocumentView;
  /** The annotations of the document, or null when the app process offers none. */
  annotator: Annotator | null;
  /** What the side panel knows about this document. */
  sidebarDoc: SidebarDocument;
  saveTimer: ReturnType<typeof setTimeout> | undefined;
  /**
   * Where the reader was when the remembered positions were forgotten. Until the reader moves
   * from there, the place of this file is not written down again.
   */
  forgottenAt: ViewPosition | null;
  /** True once the reader was told that some pages have more text than is kept. */
  limitTold: boolean;
  /**
   * Where the tab belongs among the tabs of the last session (its index there), so that tabs
   * reopened one after the other end up in the old order. Infinity for every other tab, which goes
   * to the end.
   */
  rank: number;
  /** True once a page of the document had text in a script that needs a font. */
  sawScripts: boolean;
  /** True while the engine is being asked which fonts it had to refuse. */
  fontsAsking: boolean;
  /** True once the reader was told about text that cannot be drawn for lack of a font. */
  fontsTold: boolean;
  /** True once the engine was asked, after the first change, whether it keeps the file in memory. */
  pinAsked: boolean;
  /**
   * True for a file that was signed in this window: it is shown as it was written, and editing is off
   * until the file is opened again, because any change would break the signature.
   */
  signedHere: boolean;
  /**
   * True once hidden data was removed from the document: until it is closed every save removes the
   * same kinds again (the engine and the check of the save hold them), which a line under the
   * toolbar says.
   */
  scrubbed: boolean;
  /**
   * What turning pages into images removed from the document, one sentence per time (the same line
   * says it): the engine scrubs and checks every save from then on too.
   */
  flattenNotes: string[];
  /**
   * A new document with no file of its own yet (a flat copy of a document protected by a
   * password): Save asks for a name, and the tab is not reopened at the next start.
   */
  untitled: boolean;
}

/**
 * What happened to one tab of the last session at the start. "unreached" is a file that gave no
 * answer or could not be read: it may be there again next time (a network drive that was off).
 */
type Reopened = "opened" | "locked" | "failed" | "unreached";

/** Errors of opening a file that may go away by themselves. */
const UNREACHED_CODES = new Set(["io", "engine_unavailable", "engine_stopped", "updating", "internal"]);

/** How long a tab of the last session may take to open at the start, in milliseconds. */
export const SESSION_OPEN_LIMIT_MS = 10_000;

/**
 * Failures of a save that a copy gets round: the file itself cannot be replaced (not writable,
 * held open, shared under several names, belonging to someone else, with access rights that
 * cannot be kept), but another file can be written.
 */
const COPY_REMEDY = new Set([
  "save_read_only",
  "save_locked",
  "save_hard_link",
  "save_owner_changes",
  "save_access_kept",
  "save_source_touched",
  "save_edit_unexpected",
]);

const ZOOM_CHOICES = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2, 3, 4];
const DEFAULT_POSITION_DELAY_MS = 600;
/**
 * How long the question before a web address is opened has its primary button off. A double click
 * on a link raises the question with the first press, and the second press must not answer it.
 * The delay is a little longer than the double-click time of the systems (500 ms).
 */
export const LINK_ANSWER_DELAY_MS = 700;

/** True when two places in a document are the same, as far as the reader can tell. */
function samePlace(a: ViewPosition, b: ViewPosition): boolean {
  const sameZoom = a.zoom === b.zoom || (a.zoom !== null && b.zoom !== null && Math.abs(a.zoom - b.zoom) < 1e-6);
  return a.page === b.page && Math.abs(a.offset - b.offset) < 0.002 && sameZoom;
}

const APP_NAME = "Patient Partridge";
/** How long a save is waited for before a box says that it is going on. */
const SAVE_SHEET_DELAY_MS = 500;
/**
 * How long a close, a quit, a save or a print waits for a page tool that is changing the document
 * before it asks the user what to do. A change that ends in a moment is waited for without a word.
 */
const CHANGE_GRACE_MS = 2000;
const SAVE_SLOW_DETAIL =
  "A large file or a slow drive can take a while. You can wait, or give up the changes you made: the file on the disk stays as it is. Cancel keeps the program open and lets the save carry on.";

/** Said once for a tab whose file the engine could not keep in memory at the first change. */
export const PIN_MISSED_TITLE = "Changes on the disk are not caught for this file";
export function pinMissedDetail(name: string): string {
  return `Patient Partridge keeps a copy of a file in memory from the first change on, so that another program that changes the file on the disk cannot cost you your changes. "${name}" is bigger than 512 MB, or there is not enough memory for a copy, so it is read from the disk as before. If another program changes the file while it is open here, the changes made here cannot be saved. Save soon, and do not change the file elsewhere meanwhile.`;
}

/** Said when a form field holds text that the engine did not take (it is too long, for one). */
const REFUSED_FIELD_DETAIL = "A form field holds text that the document did not accept, so that text is not in it.";

function byId<T extends HTMLElement>(root: Document, id: string): T {
  const el = root.getElementById(id);
  if (!el) throw new Error(`missing element #${id}`);
  return el as T;
}

/** The errors that only the page tools give when a change to the pages is taken back or made again. */
const PAGE_TOOL_CODES = new Set([
  "snapshot_gone",
  "undo_unavailable",
  "busy",
  "save_busy",
  "pages_not_allowed",
  "page_change_failed",
  "import_failed",
  "too_many_pages",
]);

/** The codes after which the step cannot be tried again, whatever the user does: the copy is gone. */
const NO_WAY_BACK = new Set(["snapshot_gone", "undo_unavailable"]);

/**
 * What to tell the user when taking a change back (or making it again) failed. The history keeps the
 * order of all the changes (pages, annotations, form fields), so the edits `behind` the one that
 * failed cannot be reached either, and that is said when it is true.
 */
export function undoFailure(
  error: AppErrorLike,
  direction: "undo" | "redo",
  name: string,
  behind = 0,
): { title: string; detail: string; buttons: { id: string; label: string; primary: boolean }[] } {
  const buttons = [{ id: "ok", label: "OK", primary: true }];
  const generic = direction === "undo" ? "The change could not be taken back" : "The change could not be made again";
  if (PAGE_TOOL_CODES.has(error.code)) {
    const text = describePageError(error, name);
    const known = ["snapshot_gone", "undo_unavailable", "busy", "save_busy", "pages_not_allowed"].includes(error.code);
    let detail = known
      ? text.detail
      : `${error.message ? `${error.message.charAt(0).toUpperCase()}${error.message.slice(1)}. ` : ""}The document is as it was before.`;
    if (NO_WAY_BACK.has(error.code) && behind > 0) {
      detail += ` The ${behind === 1 ? "change" : `${behind} changes`} before it in the history (pages, annotations or form fields) ${
        direction === "undo" ? "cannot be taken back" : "cannot be made again"
      } either, because the history goes one step at a time. Save the document to keep it as it is, or close it without saving to go back to the file.`;
    }
    return { title: known ? text.title : generic, detail, buttons };
  }
  return {
    title: generic,
    detail: CLEAN_REFUSALS.has(error.code)
      ? "The document is as it was before. Nothing was lost."
      : "Part of the change may have been made. The document is marked as changed; close it without saving to go back to the file.",
    buttons,
  };
}

/**
 * The commands of the app process, with every read from the file behind a document watched. When
 * the engine refuses one because the file now has other bytes than the ones it was checked on
 * (`source_changed`), or because a read of the file failed after the check, so that a page may have
 * lost content (`source_unreadable`), `told` hears which document it was and why, and the error
 * goes on to the caller as it would have without this.
 */
function watchReads(api: AppDeps["api"], told: (doc: number, why: StaleReason) => void): AppDeps["api"] {
  const watch = <T>(call: Promise<T>, doc: number): Promise<T> =>
    call.catch((error: unknown) => {
      const code = toAppError(error).code;
      if (code === "source_changed") told(doc, "file_changed");
      else if (code === "source_unreadable") told(doc, "read_failed");
      throw error;
    });
  const watched = {
    render: (doc: number, page: number, width: number, height: number) =>
      watch(api.render(doc, page, width, height), doc),
    getOutline: (doc: number) => watch(api.getOutline(doc), doc),
    getPageText: (doc: number, page: number) => watch(api.getPageText(doc, page), doc),
    getPageLinks: (doc: number, page: number) => watch(api.getPageLinks(doc, page), doc),
    searchPage: (doc: number, page: number, query: string) => watch(api.searchPage(doc, page, query), doc),
  };
  // Everything else is the original, looked up when it is called.
  return Object.assign(Object.create(api) as AppDeps["api"], watched);
}

export class App {
  private tabs: Tab[] = [];
  private activeId: number | null = null;
  private nextTabId = 1;
  /** Paths that are being opened right now, so that one file is not opened twice at once. */
  private readonly opening = new Set<string>();
  private measuring = false;
  private appName = APP_NAME;
  private reported = false;
  /** Whether the tabs are remembered for the next start (the setting "Reopen tabs at start"). */
  private reopenTabs = true;
  /** True while the tabs of the last session are being reopened: the list is not written yet. */
  private sessionHeld = false;
  /** What was last sent to be remembered, so that the same list is not sent twice. */
  private lastSession: string | null = null;
  /** Files of the last session that could not be reached at this start: kept in the list once. */
  private kept: string[] = [];
  /** True while the question before the app quits is open, so that it is not asked twice. */
  private quitting = false;
  /** What a second request to quit does while the first is still being dealt with. */
  private quitReveal: (() => void) | null = null;
  /** The tabs whose close is waiting for a change to end or asking what to do about it. */
  private readonly closing = new Set<number>();
  /** What brings up the question about a change at once, for the requests that are waiting. */
  private readonly askAtOnce = new Set<() => void>();

  private readonly stage: HTMLElement;
  private readonly empty: HTMLElement;
  private readonly dropOverlay: HTMLElement;
  private readonly noticeLayer: HTMLElement;
  private readonly protectionLine: HTMLElement;
  private protectionTold = false;
  private readonly pageInput: HTMLInputElement;
  private readonly pageTotal: HTMLElement;
  private readonly zoomSelect: HTMLSelectElement;
  private readonly zoomIn: HTMLButtonElement;
  private readonly zoomOut: HTMLButtonElement;
  private readonly tabStrip: TabStrip;
  private readonly menu: MenuController;
  private readonly sidebar: Sidebar;
  private readonly pageOps: PageOps | null;
  private readonly pagePanel: PagePanel | null;
  private readonly pageAnnounce: HTMLElement;
  private pageAnnounceFlip = false;
  /** The document whose annotations and fields wait for a page tool (see `holdEdits`). */
  private heldDoc: number | null = null;
  private readonly find: FindBar;
  private readonly signatures: SignaturePanel;
  /** The commands of the app process, with the reads of a document watched (see `watchReads`). */
  private readonly api: AppDeps["api"];
  private readonly selectionProxy: HTMLElement;
  private readonly annotbar: AnnotBar;
  private readonly designbar: DesignBar;
  private readonly picturebar: PictureBar;
  /** The picture tools ("Edit pictures"), when the app process has them. */
  private pictures: PictureEditor | null = null;
  private readonly redactbar: RedactBar;
  private redactor: Redactor | null = null;
  /** The form designer ("Edit form"), when the app process has it. */
  private designer: FormDesigner | null = null;
  private readonly annotStatus: HTMLElement;
  private readonly popovers: HTMLElement;
  /** Whether the annotation bar is shown. */
  private annotOpen = false;
  /** Makes the same sentence be read twice in a row. */
  private announceFlip = false;
  private readonly copyStatus: HTMLElement;
  /** The line of each running copy (copies of different tabs can run together) shows in one place. */
  private readonly copyLines = new Map<DocumentView, string>();
  /** The place of each path in the list of the last session, while that list is being reopened. */
  private sessionRanks = new Map<string, number>();
  private readonly printRoot: HTMLElement;
  private printJob: PrintJob | null = null;
  private printing = false;
  /**
   * The saves the reader asked for that are under way, per tab (a press on another tab is its own
   * save). A second press on the same tab is ignored, unless it is a Save and the document changed
   * since the running save began.
   */
  private readonly savingByUser = new Map<Tab, { asCopy: boolean; count: number }>();
  private readonly positionDelay: number;

  constructor(
    private readonly root: Document,
    private readonly deps: AppDeps,
  ) {
    this.stage = byId(root, "stage");
    this.empty = byId(root, "empty");
    this.dropOverlay = byId(root, "drop-overlay");
    this.noticeLayer = byId(root, "notice-layer");
    this.protectionLine = byId(root, "protection-line");
    this.pageInput = byId(root, "page-input");
    this.pageTotal = byId(root, "page-total");
    this.zoomSelect = byId(root, "zoom-select");
    this.zoomIn = byId(root, "zoom-in");
    this.zoomOut = byId(root, "zoom-out");
    this.positionDelay = deps.positionDelayMs ?? DEFAULT_POSITION_DELAY_MS;
    this.api = watchReads(deps.api, (doc, why) => this.sourceChanged(doc, why));
    this.tabStrip = new TabStrip(byId(root, "tabs"), {
      select: (id) => this.activate(id),
      close: (id) => void this.requestClose(id),
    });
    this.menu = new MenuController(byId(root, "menu-button"), byId(root, "menu"));
    this.selectionProxy = byId(root, "sel-proxy");
    this.annotStatus = byId(root, "annot-status");
    this.popovers = byId(root, "annot-popovers");
    this.annotbar = new AnnotBar(root, {
      toggle: (open) => this.setAnnotating(open, true),
      setTool: (tool) => this.active?.annotator?.setTool(tool),
      setColor: (color) => this.active?.annotator?.setColor(color),
      setPenWidth: (width) => this.active?.annotator?.setPenWidth(width),
      setStamp: (stamp) => {
        this.active?.annotator?.setStamp(stamp);
        this.active?.view.element.focus({ preventScroll: true });
      },
      openSignature: () => void this.openSignature(),
      editText: () => {
        const a = this.active?.annotator;
        if (a?.selected) void a.editText(a.selected.page, a.selected.id);
      },
      remove: () => void this.active?.annotator?.removeSelected(),
      undo: () => void this.undoActive(),
      redo: () => void this.redoActive(),
    });
    this.designbar = new DesignBar(root, {
      toggle: (open) => void this.setDesigning(open),
      setTool: (tool, viaKeyboard) => this.designer?.setTool(tool, { place: viaKeyboard }),
      remove: () => this.designer?.removeSelectedWidget(),
      undo: () => void this.undoActive(),
      redo: () => void this.redoActive(),
    });
    this.picturebar = new PictureBar(root, {
      toggle: (open) => void this.setPicturing(open),
      replace: () => this.pictures?.replacePicked(),
      remove: () => this.pictures?.removePicked(),
      undo: () => void this.undoActive(),
      redo: () => void this.redoActive(),
    });
    this.redactbar = new RedactBar(root, {
      toggle: (open) => void this.setRedacting(open),
      preview: () => void this.redactor?.preview(),
      apply: () => void this.redactor?.apply(),
      clear: () => this.redactor?.clearMarks(),
      setFlatten: (on) => {
        if (this.redactor) this.redactor.flattenRefused = on;
        this.syncRedactBar();
      },
      setPartial: (on) => {
        if (this.redactor) this.redactor.partial = on;
        this.syncRedactBar();
      },
      setClearFields: (on) => {
        if (this.redactor) this.redactor.clearSharedFields = on;
        this.syncRedactBar();
      },
      setForeign: (answer) => {
        if (this.redactor) this.redactor.foreign = answer;
        this.syncRedactBar();
      },
      markAlso: () => {
        this.redactor?.markAlso();
        this.syncRedactBar();
      },
    });
    this.copyStatus = byId(root, "copy-status");
    this.printRoot = byId(root, "print-root");
    this.find = new FindBar(root, {
      searchPage: (doc, page, query) => this.api.searchPage(doc, page, query),
      onEngineLost: (target, error) => {
        const lost = this.tabs.find((t) => t.view === target.view);
        if (lost) void this.documentLost(lost, error);
      },
      debounceMs: deps.findDebounceMs,
      redactAll: deps.redact
        ? (target, found) => {
            void (async () => {
              const marks: { page: number; rect: [number, number, number, number] }[] = [];
              for (const [page, hits] of found) {
                const text = await this.api.getPageText(target.doc, page);
                const rects = charRects(text.rects);
                for (const [start, len] of hits) {
                  for (const rect of hitBoxes(rects, start, len)) {
                    marks.push({ page, rect });
                  }
                }
              }
              const n = this.redactHits(marks);
              this.announce(n === 1 ? "1 match marked for redaction" : `${n} matches marked for redaction`);
            })();
          }
        : undefined,
    });
    this.pageAnnounce = byId(root, "pt-announce");
    this.pageOps = null;
    this.pagePanel = null;
    if (deps.pages) {
      const host: PageHost & PagePanelHost = {
        target: () => {
          const t = this.active;
          return t ? { doc: t.doc, name: t.name, history: t.history, pages: t.sidebarDoc.pages } : null;
        },
        // A change made for a document is made to that document, whichever tab is in front.
        targetOf: (doc) => {
          const t = this.tabs.find((x) => x.doc === doc);
          return t ? { doc: t.doc, name: t.name, history: t.history, pages: t.sidebarDoc.pages } : null;
        },
        applyPages: (doc, pages, show) => this.applyPages(doc, pages, show),
        notice: (options) => showNotice(this.noticeLayer, options),
        lost: async (doc, error) => {
          const tab = this.tabs.find((t) => t.doc === doc);
          if (tab) await this.documentLost(tab, error);
        },
        settle: (doc, options) => this.settleBeforePages(doc, options?.copies === true),
        keepsRefusedText: (doc) => this.keepRefusedText(doc),
        pickFiles: () => deps.pickFiles(),
        announce: (text) => this.announcePages(text),
        // Every later save is scrubbed and checked, as after removing hidden data.
        flattened: (doc, note) => {
          const tab = this.tabs.find((t) => t.doc === doc);
          if (!tab) return;
          tab.flattenNotes.push(note);
          this.syncScrubLine();
        },
        flatCopied: (doc) => this.flatCopied(doc),
        layer: this.noticeLayer,
        busyLayer: byId(root, "busy-strip"),
        currentPage: () => this.active?.view.currentPageIndex ?? 0,
        goToPage: (index) => this.active?.view.goToPage(index),
        render: (doc, page, width, height) => deps.api.render(doc, page, width, height),
      };
      const ops = new PageOps(deps.pages, host, {
        busyChanged: (busy) => {
          this.pagePanel?.setBusy(busy);
          this.holdEdits(busy);
        },
        busyDelayMs: deps.pageBusyDelayMs,
      });
      this.pageOps = ops;
      this.pagePanel = new PagePanel(root, ops, host);
      if (deps.edit) {
        this.pictures = new PictureEditor(deps.edit, {
          target: () => this.pictureTarget(this.active),
          targetOf: (doc) => this.pictureTarget(this.tabs.find((t) => t.doc === doc) ?? null),
          ops,
          notice: (options) => showNotice(this.noticeLayer, options),
          announce: (text) => this.announce(text),
          changed: () => this.syncPictureBar(),
          lost: host.lost,
          pageChanged: (doc, page) => this.sidebar.pageChanged(doc, page),
        });
      }
      if (deps.redact) {
        this.redactor = new Redactor(deps.redact, {
          target: () => this.pictureTarget(this.active),
          ops,
          notice: (options) => showNotice(this.noticeLayer, options),
          announce: (text) => this.announce(text),
          changed: () => this.syncRedactBar(),
          lost: host.lost,
          pageChanged: (doc, page) => this.sidebar.pageChanged(doc, page),
        });
      }
      if (ops.canDesign) {
        this.designer = new FormDesigner(root, {
          target: () => {
            const t = this.active;
            return t ? { doc: t.doc, name: t.name, view: t.view, history: t.history, pages: t.sidebarDoc.pages } : null;
          },
          api: deps.pages,
          ops,
          pageText: (doc, page) => deps.api.getPageText(doc, page),
          notice: (options) => showNotice(this.noticeLayer, options),
          announce: (text) => this.announce(text),
          changed: () => this.syncDesignBar(),
          pendingChanged: (doc) => {
            const tab = this.tabs.find((t) => t.doc === doc);
            if (tab) this.historyChanged(tab);
          },
        });
      }
    }
    this.sidebar = new Sidebar(root, {
      api: this.api,
      storage: deps.storage ?? null,
      thumbs: deps.thumbSettleMs === undefined ? undefined : { settleMs: deps.thumbSettleMs },
      pagePanel: this.pagePanel ?? undefined,
    });
    this.signatures = new SignaturePanel(root, { api: deps.api, delayMs: deps.signaturesDelayMs });
  }

  /**
   * The pages of a document changed (a page tool, or taking one back): the view and the side panel
   * lay out again for the new list, and a search of the old pages is dropped, because page numbers
   * now mean other pages.
   */
  private applyPages(doc: number, pages: PageSizePt[], show?: number): void {
    const tab = this.tabs.find((t) => t.doc === doc);
    if (!tab) return;
    tab.sidebarDoc.pages = pages;
    // The designer reads the fields again: it is told before the new layers ask for them.
    this.designer?.pagesChanged(doc);
    this.pictures?.pagesChanged(doc);
    tab.view.replacePages(pages, show);
    // What the annotations of the tab keep by page number and by id means other things now.
    tab.annotator?.pagesChanged();
    this.find.forget(tab.view);
    if (this.active === tab) {
      this.find.setTarget(null);
      this.find.setTarget({ doc: tab.doc, view: tab.view });
      this.pageTotal.textContent = `/ ${pages.length}`;
      this.showCurrentPage();
    }
    this.sidebar.pagesChanged(doc);
  }

  /**
   * A page tool (or taking one back) works on the document `busyDoc`: its annotation tools, the box
   * for the text of a note and the fields of its form wait until it is done, and say so. A change
   * begun meanwhile would run after the pages changed, with page numbers that mean other pages.
   */
  private holdEdits(busy: boolean): void {
    this.designer?.setBusy(busy);
    const doc = busy ? (this.pageOps?.busyDoc ?? null) : this.heldDoc;
    this.heldDoc = busy ? doc : null;
    const tab = doc === null ? undefined : this.tabs.find((t) => t.doc === doc);
    if (!tab) return;
    // A file that was signed here stays held, whatever a page tool does.
    tab.view.holdEdits(busy || tab.signedHere);
    tab.annotator?.setHeld(busy || tab.signedHere);
    if (this.active === tab) this.syncAnnotBar();
  }

  /**
   * Before a page tool begins: what was typed in a field is sent, the box of a note is saved or
   * closed and the changes under way are made, so that they are part of the document first. Text a
   * field refused is not in the document and would be lost with the pages it was typed on: the tool
   * does not begin until the reader has dealt with it.
   */
  private async settleBeforePages(doc: number, copies = false): Promise<boolean> {
    const tab = this.tabs.find((t) => t.doc === doc);
    if (!tab) return true;
    // The file that was just signed is not changed: a page tool would break the signature. Copying
    // pages out writes a new file and leaves the signed one as it is.
    if (tab.signedHere && !copies) {
      await this.tellSigned("page changes");
      return false;
    }
    await tab.view.flushForms().catch(() => undefined);
    await tab.annotator?.flush();
    if (!this.tabs.includes(tab)) return false;
    return this.keepRefusedText(doc);
  }

  /** Says that what the person asked for is off in a file that was signed here. */
  private async tellSigned(what: string): Promise<void> {
    await showNotice(this.noticeLayer, {
      title: CERT_WORDS.signedTitle,
      detail: CERT_WORDS.signedOff(what),
      buttons: [{ id: "ok", label: "OK", primary: true }],
    });
  }

  /**
   * False, after saying why, when a field of the document holds text the engine refused: the pages
   * of a tool, or of a step back or forward, would replace the field and the text with it.
   */
  private async keepRefusedText(doc: number): Promise<boolean> {
    const tab = this.tabs.find((t) => t.doc === doc);
    if (!tab || !tab.view.hasRefusedFormInput) return true;
    await this.tellRefusedField(tab, "pages");
    return false;
  }

  private announcePages(text: string): void {
    this.pageAnnounceFlip = !this.pageAnnounceFlip;
    this.pageAnnounce.textContent = this.pageAnnounceFlip ? text : `${text}\u00a0`;
  }

  init(): void {
    byId(this.root, "protection-dismiss").addEventListener("click", () => {
      this.protectionLine.hidden = true;
    });
    byId(this.root, "open-button").addEventListener("click", () => void this.openDialog());
    byId(this.root, "print-button").addEventListener("click", () => void this.printActive());
    for (const [id, asCopy] of [
      ["save-button", false],
      ["save-copy-button", true],
    ] as const) {
      const button = byId(this.root, id);
      button.addEventListener("click", () => {
        void this.saveFromUser(asCopy).then((ran) => {
          // The focus goes back to the document, unless a question is open or the save sent the
          // reader somewhere (to a field, say).
          const at = this.root.activeElement;
          if (ran && this.noticeLayer.childElementCount === 0 && (at === button || at === null || at === this.root.body)) {
            this.active?.view.element.focus({ preventScroll: true });
          }
        });
      });
    }
    byId(this.root, "empty-open").addEventListener("click", () => void this.openDialog());
    byId(this.root, "sign-button").addEventListener("click", () => {
      this.menu.close();
      void this.signWithCertificate();
    });
    byId(this.root, "scrub-button").addEventListener("click", () => {
      this.menu.close();
      void this.removeHiddenData();
    });
    this.zoomIn.addEventListener("click", () => this.active?.view.stepZoom(1));
    this.zoomOut.addEventListener("click", () => this.active?.view.stepZoom(-1));
    this.zoomSelect.addEventListener("change", () => this.onZoomSelect());
    this.pageInput.addEventListener("keydown", (e) => this.onPageInputKey(e));
    this.pageInput.addEventListener("blur", () => this.showCurrentPage());
    this.root.addEventListener("keydown", (e) => this.onKeyDown(e));
    this.root.addEventListener("copy", (e) => this.onCopy(e));
    this.initContextMenu();
    this.initTheme();
    this.initReopenSetting();
    byId(this.root, "forget-positions").addEventListener("click", () => void this.forgetPositions());
    byId(this.root, "forget-signatures").addEventListener("click", () => void this.forgetSignatures());
    // The reader's place is saved when they rest, and again when the window goes away.
    this.root.addEventListener("visibilitychange", () => {
      if (this.root.visibilityState === "hidden") this.saveAll();
    });
    this.root.defaultView?.addEventListener("pagehide", () => this.saveAll());
    this.buildZoomOptions(null);
    this.syncChrome(false);
    void this.deps.api.measureMode().then((on) => (this.measuring = on));
  }

  /** The document that is shown, if any. */
  get currentView(): DocumentView | null {
    return this.active?.view ?? null;
  }

  /** How many documents are open. */
  get tabCount(): number {
    return this.tabs.length;
  }

  /**
   * The edit history of the document that is shown: a feature that changes a document pushes
   * what it did here, and the tab, the window title and the questions before closing, quitting
   * and updating follow.
   */
  get currentHistory(): EditHistory | null {
    return this.active?.history ?? null;
  }

  /** Records an edit of the document that is shown. Does nothing when there is none. */
  recordEdit(edit: Edit): void {
    this.active?.history.push(edit);
  }

  /** Resolves when no page tool is working: what it changes counts as unsaved only when it is done. */
  settled(): Promise<void> {
    return this.pageOps?.busy ? this.pageOps.whenIdle() : Promise.resolve();
  }

  /**
   * True when a document has changes that are not saved: the history says so, or a change is still
   * being made, or text typed in the box of a note has not been saved yet, or text typed in a field
   * of a form has not been sent yet (it will be, before anything looks at the document, but the tab
   * counts as changed from the first key).
   */
  private isDirty(tab: Tab): boolean {
    return tab.history.dirty || (tab.annotator?.unsaved ?? false) || tab.view.hasPendingFormInput;
  }

  /** How many documents have changes that are not saved. */
  get unsavedCount(): number {
    return this.tabs.filter((t) => this.isDirty(t)).length;
  }

  /** Sends what was typed in the forms of every tab, and waits for the changes to be made. */
  private async flushForms(tabs: Tab[] = this.tabs): Promise<void> {
    await Promise.all(tabs.map((t) => t.view.flushForms().catch(() => undefined)));
  }

  /**
   * The paths of the open documents, the one in view first. The place of the reader in each of them
   * is written down first, because the app is about to be restarted (after an update).
   */
  openDocumentPaths(): string[] {
    this.saveAll();
    const active = this.active;
    // A document with no file of its own cannot be opened again.
    const others = this.tabs.filter((t) => t !== active && !t.untitled).map((t) => t.path);
    return active && !active.untitled ? [active.path, ...others] : others;
  }

  /**
   * The document of a tab became a flat copy of itself (it was protected by a password; the copy
   * has none): it is a new document now, in a new tab of its own with no file, and the protected
   * file is left as it is. Save asks for a name.
   */
  private flatCopied(doc: number): void {
    const tab = this.tabs.find((t) => t.doc === doc);
    if (!tab) return;
    clearTimeout(tab.saveTimer);
    tab.saveTimer = undefined;
    const old = tab.id;
    tab.id = this.nextTabId++;
    if (this.activeId === old) this.activeId = tab.id;
    tab.untitled = true;
    tab.path = "";
    tab.name = flatCopyName(tab.name);
    this.syncChrome();
  }

  /**
   * Opens the files that were open before an update. They are what the reader had, so the rules
   * for files that are named at the start do not apply: there is no limit of eight, and a file
   * without the ending .pdf is opened too. The first one is shown.
   */
  async restorePaths(paths: string[]): Promise<void> {
    if (paths.length > 0) await this.openPaths(paths);
  }

  /**
   * The start of the app. Opens, in this order: the files that were open before an update (all of
   * them, whatever the setting says), or else the tabs of the last session; then the files named
   * on the command line or sent by the system, which take the focus. The list of tabs is not
   * written until this is done, so that the tabs still to come back are not forgotten.
   */
  async start(from: { restored?: string[]; session?: SessionTabs | null; given?: string[] }): Promise<void> {
    this.sessionHeld = true;
    try {
      const given = from.given ?? [];
      if ((from.restored ?? []).length > 0) {
        await this.restorePaths(from.restored ?? []);
        if (given.length > 0) await this.openChosen(given);
      } else {
        await this.reopenSession(from.session, given);
      }
    } finally {
      this.releaseSession();
    }
  }

  /** The list of tabs may be written from now on, with the tabs that are open at this moment. */
  private releaseSession(): void {
    this.sessionHeld = false;
    this.saveSession();
  }

  /**
   * Reopens the tabs of the last session in their old order. The files named at the start open
   * first and take the focus, and no tab of the last session can hold them back. The tab that was
   * in view comes first among the others and is shown when nothing else is; the rest follow one at
   * a time, so that many tabs do not hold the start back. Nothing asks a question: a file that
   * cannot be opened is skipped, and one notice at the end says how many. A file that does not
   * answer within `sessionOpenLimitMs` counts as one that could not be opened.
   */
  private async reopenSession(saved: SessionTabs | null | undefined, given: string[]): Promise<void> {
    const named = wantedPdfPaths(given).slice(0, MAX_OPEN_AT_ONCE);
    // A named file that is in the list already is one tab, not two: it takes no room of its own,
    // unless the list is cut and leaves it out.
    const savedPaths = new Set(saved?.paths ?? []);
    const extra = named.filter((p) => !savedPaths.has(p)).length;
    // Named files that the cut leaves out are opened as named files, so they take room too. Cutting
    // more can leave out another named file, so the cut is made again until the count stops growing.
    let cutNamed = 0;
    let pick = pickSessionTabs(saved, MAX_TABS - extra);
    for (;;) {
      const now = named.filter((p) => savedPaths.has(p) && !pick.paths.includes(p)).length;
      if (now <= cutNamed) break;
      cutNamed = now;
      pick = pickSessionTabs(saved, MAX_TABS - extra - cutNamed);
    }
    // A named file takes the place it had in the list.
    this.sessionRanks = new Map(pick.paths.map((p, i) => [p, i]));
    const naming = given.length > 0 ? this.openChosen(given) : Promise.resolve();
    try {
      await this.reopenPicked(pick, savedPaths, named, saved, naming);
    } finally {
      this.sessionRanks = new Map();
    }
  }

  private async reopenPicked(
    pick: { paths: string[]; active: number; left: number },
    savedPaths: Set<string>,
    named: string[],
    saved: SessionTabs | null | undefined,
    naming: Promise<void>,
  ): Promise<void> {
    if (pick.paths.length === 0) {
      await naming;
      return;
    }
    // A file that could not be reached gets one more start before it is forgotten: the network
    // may have been down.
    const failedBefore = new Set(saved?.failed ?? []);
    this.kept = [];
    // Named files that the list cut are opened as named files: they are not lost.
    let failed = pick.left - named.filter((p) => savedPaths.has(p) && !pick.paths.includes(p)).length;
    let locked = 0;
    const count = (result: Reopened, path: string) => {
      if (result === "locked") locked++;
      else if (result !== "opened") {
        failed++;
        if (result === "unreached" && !failedBefore.has(path)) this.kept.push(path);
      }
    };
    // The tab that was in view comes first, then the others in their old order.
    const order = [pick.active, ...pick.paths.keys()].filter((v, i, all) => all.indexOf(v) === i);
    for (const i of order) {
      const path = pick.paths[i];
      if (named.includes(path)) continue;
      count(await this.reopen(path, i), path);
    }
    await naming;
    this.tellAboutSession(failed, locked, pick.left > 0);
  }

  /**
   * Opens a file of the last session without asking anything. It is shown only if nothing else is
   * shown by then, so a file named at the start or opened by hand keeps the focus.
   */
  private async reopen(path: string, rank: number): Promise<Reopened> {
    if (this.tabs.some((t) => t.path === path) || this.opening.has(path)) return "opened";
    this.opening.add(path);
    const started = this.deps.now();
    try {
      const opened = await this.openWithin(path);
      if (opened === null) return "unreached";
      if (opened.pages.length === 0) {
        // No dialog per file at the start: it counts in the one notice.
        void this.deps.api.close(opened.doc).catch(() => undefined);
        return "failed";
      }
      this.addTab(opened, path, started, false, rank);
      return "opened";
    } catch (e) {
      const error = toAppError(e);
      // A protected file is not asked for its password at the start: it stays closed.
      if (describeError(error).action === "password") return "locked";
      return UNREACHED_CODES.has(error.code) ? "unreached" : "failed";
    } finally {
      this.opening.delete(path);
    }
  }

  /**
   * Asks the app process to open a file, and gives up on it after `sessionOpenLimitMs`: then the
   * list of tabs is released and null is given. A document that arrives after that is closed.
   */
  private async openWithin(path: string): Promise<OpenedDocument | null> {
    const limit = this.deps.sessionOpenLimitMs ?? SESSION_OPEN_LIMIT_MS;
    const pending = this.deps.api.open(path);
    let late = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const giveUp = new Promise<null>((resolve) => {
      timer = setTimeout(() => {
        late = true;
        this.releaseSession();
        resolve(null);
      }, limit);
    });
    pending.then(
      (doc) => {
        if (late) void this.deps.api.close(doc.doc).catch(() => undefined);
      },
      () => undefined,
    );
    try {
      return await Promise.race([pending, giveUp]);
    } finally {
      clearTimeout(timer);
    }
  }

  /** One calm message about the tabs that did not come back, if there are any. */
  private tellAboutSession(failed: number, locked: number, overLimit: boolean): void {
    if (failed === 0 && locked === 0) return;
    const parts: string[] = [];
    if (failed > 0) {
      const tabs = failed === 1 ? "1 tab" : `${failed} tabs`;
      const files = failed === 1 ? "The file may have" : "The files may have";
      const limit = overLimit ? ` Patient Partridge keeps at most ${MAX_TABS} documents open.` : "";
      parts.push(`${tabs} from your last session could not be opened. ${files} moved or been deleted.${limit}`);
    }
    if (locked > 0) {
      const files = locked === 1 ? "1 password protected file was" : `${locked} password protected files were`;
      parts.push(`${files} left closed. Open ${locked === 1 ? "it" : "them"} yourself to enter the password.`);
    }
    void showNotice(this.noticeLayer, {
      title: "Some tabs were not reopened",
      detail: parts.join(" "),
      buttons: [{ id: "ok", label: "OK", primary: true }],
    });
  }

  /** Closes the settings menu, if it is open. */
  closeMenu(): void {
    this.menu.close();
  }

  setDropActive(active: boolean): void {
    this.dropOverlay.hidden = !active;
  }

  private get active(): Tab | null {
    return this.tabs.find((t) => t.id === this.activeId) ?? null;
  }

  // ---- opening and closing ---------------------------------------------------

  async openDialog(): Promise<void> {
    // The same choice and the same limit as for files that are dropped or named at the start.
    await this.openChosen(await this.deps.pickFiles());
  }

  /**
   * Opens the files chosen in the file dialog, dropped on the window or named at the start. At most
   * `MAX_OPEN_AT_ONCE` PDF files open at once; the reader is told how many were left out.
   */
  async openChosen(paths: string[]): Promise<void> {
    const wanted = wantedPdfPaths(paths);
    const chosen = wanted.slice(0, MAX_OPEN_AT_ONCE);
    if (chosen.length === 0) return;
    const opening = this.openPaths(chosen);
    const left = wanted.length - chosen.length;
    if (left > 0) {
      void showNotice(this.noticeLayer, {
        title: "Not all files were opened",
        detail: `At most ${MAX_OPEN_AT_ONCE} files are opened at once. ${left === 1 ? "1 file was" : `${left} files were`} left out. Open ${left === 1 ? "it" : "them"} again in a smaller group.`,
        buttons: [{ id: "ok", label: "OK", primary: true }],
      });
    }
    await opening;
  }

  /** Opens several files. The first one is shown; the others open in tabs behind it. */
  async openPaths(paths: string[]): Promise<void> {
    await Promise.all(paths.map((path, i) => this.openPath(path, undefined, i === 0)));
  }

  /** Opens a file in a tab. If it needs a password the user is asked for one. */
  async openPath(path: string, password?: string, activate = true): Promise<void> {
    const existing = this.tabs.find((t) => t.path === path);
    if (existing) {
      if (activate) this.activate(existing.id);
      return;
    }
    if (this.opening.has(path)) return;
    this.opening.add(path);
    try {
      await this.openNew(path, password, activate);
    } finally {
      this.opening.delete(path);
    }
  }

  /** Opens a file that is not open yet. A question about it (password, try again) stays inside. */
  private async openNew(path: string, password: string | undefined, activate: boolean): Promise<void> {
    const name = fileNameOf(path);
    const started = this.deps.now();
    let opened: OpenedDocument;
    try {
      opened = await this.deps.api.open(path, password);
    } catch (e) {
      await this.openFailed(path, name, toAppError(e), activate);
      return;
    }
    this.addTab(opened, path, started, activate);
  }

  /**
   * Windows: the PDF reader is locked into its sandbox, but the computer did not confirm that the
   * network is blocked for it. One calm line, once; the user can dismiss it. (The reason is in the
   * engine's greeting, not shown here.)
   */
  private tellAboutNetworkBlock(opened: OpenedDocument): void {
    if (!opened.networkNotProved || this.protectionTold) return;
    this.protectionTold = true;
    byId(this.root, "protection-text").textContent =
      "Windows did not confirm that network access is blocked for the PDF reader on this computer. It still runs in its protective sandbox.";
    this.protectionLine.hidden = false;
  }

  private async openFailed(
    path: string,
    name: string,
    error: AppErrorLike,
    activate: boolean,
  ): Promise<void> {
    const text = describeError(error, name);
    if (text.action === "password") {
      const answer = await showNotice(this.noticeLayer, {
        title: text.title,
        detail: text.detail,
        password: true,
        buttons: [
          { id: "cancel", label: "Cancel" },
          { id: "open", label: "Open", primary: true },
        ],
      });
      if (answer.button === "open" && answer.password) {
        await this.openNew(path, answer.password, activate);
      }
      return;
    }
    if (text.action === "retry") {
      const answer = await showNotice(this.noticeLayer, {
        title: text.title,
        detail: text.detail,
        buttons: [
          { id: "close", label: "Close" },
          { id: "retry", label: "Try again", primary: true },
        ],
      });
      if (answer.button === "retry") await this.openNew(path, undefined, activate);
      return;
    }
    await showNotice(this.noticeLayer, {
      title: text.title,
      detail: text.detail,
      buttons: [{ id: "ok", label: "OK", primary: true }],
    });
  }

  private addTab(
    opened: OpenedDocument,
    path: string,
    started: number,
    activate: boolean,
    rank = Infinity,
  ): void {
    this.tellAboutNetworkBlock(opened);
    // A file named at the start that was in the last session's list goes back to its old place.
    if (rank === Infinity) rank = this.sessionRanks.get(path) ?? Infinity;
    const openedAfter = this.deps.now() - started;
    const tab: Tab = {
      id: this.nextTabId++,
      doc: opened.doc,
      path,
      name: opened.name,
      history: new EditHistory(),
      dirtyTold: false,
      saving: null,
      savingFrom: 0,
      view: undefined as unknown as DocumentView,
      annotator: null,
      sidebarDoc: undefined as unknown as SidebarDocument,
      saveTimer: undefined,
      forgottenAt: null,
      limitTold: false,
      rank,
      sawScripts: false,
      fontsAsking: false,
      fontsTold: false,
      pinAsked: false,
      signedHere: false,
      scrubbed: false,
      flattenNotes: [],
      untitled: false,
    };
    tab.view = new DocumentView(
      { doc: opened.doc, pages: opened.pages },
      this.api,
      {
        onPageChange: (page) => {
          if (this.active !== tab) return;
          this.showCurrentPage(page);
          this.sidebar.setCurrentPage(page);
        },
        onZoomChange: (zoom, mode) => {
          if (this.active === tab) this.showZoom(zoom, mode);
        },
        onFatal: (error) => void this.documentLost(tab, error),
        onFirstPaint: () => {
          // Thumbnails wait for this: the page the reader asked for comes first.
          if (this.active === tab) this.sidebar.notifyPainted();
          // The measurement run opens one file; report that one.
          if (!this.measuring || this.reported) return;
          this.reported = true;
          const paintedAfter = this.deps.now() - started;
          void this.deps.api.measureReport(openedAfter, paintedAfter, opened.pages.length);
        },
        onViewChange: () => this.scheduleSave(tab),
        onLink: (link, page) => void this.onLink(tab, link, page),
        onSelectionChange: (has) => {
          if (!has && this.active === tab) this.selectionProxy.textContent = "";
        },
        onSelectionSettled: () => {
          tab.annotator?.selectionSettled();
          this.updateSelectionProxy(tab);
        },
        onTextLimit: () => void this.textLimitHit(tab),
        onScripts: () => {
          tab.sawScripts = true;
          void this.fontsMissed(tab);
        },
        onPageDrawn: () => void this.fontsMissed(tab),
        annotations: {
          onSelect: (page, id) => tab.annotator?.onSelect(page, id),
          onPlace: (page, x, y, client) => tab.annotator?.onPlace(page, x, y, client),
          onStroke: (page, points) => tab.annotator?.onStroke(page, points),
          onMove: (page, id, dx, dy) => tab.annotator?.onMove(page, id, dx, dy),
          onResize: (page, id, rect) => tab.annotator?.onResize(page, id, rect),
          onEdit: (page, id) => tab.annotator?.onEdit(page, id),
          onLoadFailed: (page, error) => tab.annotator?.onLoadFailed(page, error),
        },
      },
      { start: opened.position ?? null, limits: this.deps.viewLimits, forms: this.formsFor(tab) },
    );
    tab.annotator = this.makeAnnotator(tab);
    tab.history.onChange(() => this.historyChanged(tab));
    tab.sidebarDoc = {
      doc: opened.doc,
      pages: opened.pages,
      goToPage: (index) => tab.view.goToPage(index),
      hasPainted: () => tab.view.hasPainted,
      currentPage: () => tab.view.currentPageIndex,
    };
    // Tabs of the last session go where they were; any other tab goes to the end.
    const before = this.tabs.findIndex((t) => t.rank > rank);
    if (before < 0) this.tabs.push(tab);
    else this.tabs.splice(before, 0, tab);
    this.stage.append(tab.view.element);

    const showIt = activate || this.activeId === null;
    if (showIt) {
      this.activate(tab.id);
    } else {
      // Opened behind the one that is shown: it starts when its tab is first selected.
      tab.view.setActive(false);
      this.syncChrome();
    }
    if (opened.pages.length === 0) {
      void showNotice(this.noticeLayer, {
        title: "This PDF has no pages",
        detail: `"${opened.name}" opened, but it does not contain any pages to show.`,
        buttons: [{ id: "ok", label: "OK", primary: true }],
      });
    }
  }

  /**
   * What the view of a tab needs to let the reader fill in a form: the three commands, and a place to
   * record each change, so that it can be taken back and the document counts as changed.
   */
  private formsFor(tab: Tab): ViewerOptions["forms"] {
    const api = this.deps.api;
    if (!api.formInfo || !api.getFormFields || !api.setFormField) return undefined;
    const forms: FormsApi = {
      formInfo: (doc) => (api.formInfo as NonNullable<typeof api.formInfo>)(doc),
      getFormFields: (doc, page) => (api.getFormFields as NonNullable<typeof api.getFormFields>)(doc, page),
      setFormField: (doc, page, index, name, value) =>
        (api.setFormField as NonNullable<typeof api.setFormField>)(doc, page, index, name, value),
    };
    return {
      api: forms,
      record: (edit) => this.recordFormEdit(tab, edit),
      pending: () => this.historyChanged(tab),
      kept: () => {
        tab.history.markUnsaved();
        // The fill may have changed fields on any page: every thumbnail is drawn again, also
        // those of pages the main view has not shown.
        this.sidebar.allPagesChanged(tab.doc);
      },
      redrawn: (page) => this.sidebar.pageChanged(tab.doc, page),
    };
  }

  /**
   * Puts a change of a form in the history of its tab. While an undo or a redo is still running the
   * history refuses it, so the change waits for the end of that (a moment) and is not lost.
   */
  private recordFormEdit(tab: Tab, edit: FormEdit): void {
    try {
      tab.history.push(edit);
    } catch {
      // The change is made, so it is recorded however long the undo or redo takes.
      if (this.tabs.includes(tab)) {
        setTimeout(() => this.recordFormEdit(tab, edit), 20);
      }
    }
  }

  /**
   * A page with text in a script that needs a font was read or drawn. If the PDF carries its fonts
   * nothing is wrong. If it does not, PDFium asks the engine for one, and when the engine has none
   * it can use (this computer has none of the fonts it looks for, one is damaged, or the document
   * names more fonts than the engine hands out) that text is drawn as blanks. The engine remembers
   * which scripts it had to refuse; one calm message, once for the tab, says what that means.
   * Asked again after each page drawn until the reader has been told.
   */
  private async fontsMissed(tab: Tab): Promise<void> {
    if (tab.fontsTold || tab.fontsAsking || !tab.sawScripts || !this.deps.api.missedFonts) return;
    if (!this.tabs.includes(tab)) return;
    tab.fontsAsking = true;
    let missed: string[];
    try {
      missed = await this.deps.api.missedFonts(tab.doc);
    } catch {
      return;
    } finally {
      tab.fontsAsking = false;
    }
    if (missed.length === 0 || tab.fontsTold || !this.tabs.includes(tab)) return;
    tab.fontsTold = true;
    await showNotice(this.noticeLayer, {
      title: "Some text may not show",
      detail: `"${tab.name}" has text in ${describeFontScripts(missed)} that the file does not carry the fonts for, and the reader could not use a font of this computer for it, so that text shows as blanks. You can still search, select and copy it. The reader only looks for a few fonts that come with the system (the list is in the project's documentation). If you install one of them for all users, close this tab and open the file again; a font installed for one user only is not used.`,
      buttons: [{ id: "ok", label: "OK", primary: true }],
    });
  }

  /** A page of a tab has more text or more links than the window may keep. Told once for the tab. */
  private async textLimitHit(tab: Tab): Promise<void> {
    if (tab.limitTold || !this.tabs.includes(tab)) return;
    tab.limitTold = true;
    await showNotice(this.noticeLayer, {
      title: "Some pages have a lot of text",
      detail: `Some pages of "${tab.name}" have more text or links than Patient Partridge keeps in memory at once. They look the same, but on those pages some text may not be selectable, some search matches may not be marked and some links may not be pressable. Select all with Copy, and Find, still reach all of the text. Scrolling on can bring them back.`,
      buttons: [{ id: "ok", label: "OK", primary: true }],
    });
  }

  /** Brings a tab to the front. */
  activate(id: number): void {
    const next = this.tabs.find((t) => t.id === id);
    if (!next) return;
    const previous = this.active;
    if (previous && previous !== next) {
      // What the designer holds for the tab that is left is sent for that tab, before the tab in front
      // changes (the batch names its document, so it reaches the right one either way).
      void this.designer?.flush(previous.doc);
      this.saveNow(previous);
      previous.view.setActive(false);
    }
    this.activeId = id;
    if (!next.view.isActive) {
      // A tab that was behind: it comes back where it was (or starts, if it was never shown).
      next.view.setActive(true);
    } else if (!next.view.hasStarted) {
      // A tab that was just opened: it is active already, but has not been laid out yet.
      next.view.start();
    }
    this.syncChrome();
    void this.designer?.followTab();
    this.pictures?.followTab();
    next.view.element.focus({ preventScroll: true });
  }

  /**
   * Closes a tab at the user's request. A document with changes that are not saved asks first:
   * save, give the changes up, or keep the tab. Resolves with true when the tab is closed.
   */
  async requestClose(id: number): Promise<boolean> {
    const first = this.tabs.find((t) => t.id === id);
    if (!first) return true;
    // A page tool that is still working makes the document dirty when it is done. A tab that
    // looks clean now is closed with that change lost, so a change that ends in a moment is waited
    // for. One that takes long is put to the user: wait, or leave now and lose the change and what
    // is not saved. A tool that works on another document is none of this tab's business.
    if (this.pageOps?.busyOn(first.doc)) {
      if (this.closing.has(id)) {
        // Asked again while the first request is waiting: the question comes at once.
        for (const ask of this.askAtOnce) ask();
        return false;
      }
      this.closing.add(id);
      try {
        const ended = await this.changeEnded(first.doc);
        if (!ended && this.tabs.includes(first) && this.pageOps.busyOn(first.doc)) {
          if ((await this.askAboutChange(first, "close")) === "wait") return false;
          // The change may have ended while the question was open; then the ordinary questions follow.
          if (this.tabs.includes(first) && this.pageOps.busyOn(first.doc)) {
            this.closeTab(first.id);
            return true;
          }
        }
      } finally {
        this.closing.delete(id);
      }
    }
    const tab = this.tabs.find((t) => t.id === id);
    if (!tab) return true;
    // What was typed and not left yet is part of the document before the question is asked.
    if (tab.view.hasPendingFormInput) await this.flushForms([tab]);
    if (!this.tabs.includes(tab)) return true;
    if (!this.isDirty(tab)) {
      this.closeTab(id);
      return true;
    }
    const answer = await showNotice(this.noticeLayer, {
      title: `Save changes to "${tab.name}"?`,
      detail: `${tab.view.hasRefusedFormInput ? `${REFUSED_FIELD_DETAIL} ` : ""}If you close it without saving, the changes you made are lost.`,
      buttons: [
        { id: "cancel", label: "Cancel", safe: true },
        { id: "discard", label: "Don't save" },
        { id: "save", label: "Save", primary: true },
      ],
    });
    if (answer.button === "cancel") return false;
    if (answer.button === "save") {
      const ended = await this.waitForSave(() => this.saveTab(tab, false), {
        title: `Saving "${tab.name}"…`,
        detail: SAVE_SLOW_DETAIL,
        leave: "Don't save",
      });
      if (ended === "stay" || ended === "unsaved") return false;
    }
    // The tab may be gone already (its engine stopped while the question was open).
    if (this.tabs.includes(tab)) this.closeTab(tab.id);
    return true;
  }

  /**
   * Waits for a save that the user asked for, and does not leave the window without an answer if
   * it takes long: after a moment a box shows that the save is going on, and lets the user stop
   * waiting (the save carries on, the program stays open) or give the changes up. A second request
   * to close or quit shows the box at once. Resolves with "saved" or "unsaved" when the save ends
   * (see `saveTab`), "stay" when the user stopped waiting, "leave" when the changes are given up.
   * `work` is told when the user stops waiting, so that it saves no more documents.
   */
  private async waitForSave(
    work: (halt: AbortSignal) => Promise<boolean>,
    text: { title: string; detail: string; leave: string },
  ): Promise<"saved" | "unsaved" | "stay" | "leave"> {
    const halt = new AbortController();
    const over = new AbortController();
    let shown = false;
    let choose!: (answer: "stay" | "leave") => void;
    const chosen = new Promise<"stay" | "leave">((resolve) => (choose = resolve));
    const reveal = () => {
      if (over.signal.aborted) return;
      // The save waits for the answer to a question (or an error) that is open: a second box with
      // a moving bar beside it, and the focus, would only be in the way. The question has the focus.
      if (!shown && this.noticeLayer.childElementCount > 0) {
        this.focusTopNotice();
        return;
      }
      if (!shown) {
        shown = true;
        void showNotice(this.noticeLayer, {
          title: text.title,
          detail: text.detail,
          busy: true,
          signal: over.signal,
          buttons: [
            { id: "stay", label: "Cancel", safe: true },
            { id: "leave", label: text.leave },
          ],
        }).then((answer) => {
          if (answer.button === "leave") choose("leave");
          else if (answer.button !== "dismissed") choose("stay");
        });
      }
      this.focusTopNotice();
    };
    // While a question is open the timer is held: it looks again after the same time, so the box
    // still comes up when the save goes on long after the answer.
    let timer: ReturnType<typeof setTimeout>;
    const tick = () => {
      if (over.signal.aborted) return;
      if (this.noticeLayer.childElementCount > 0) timer = setTimeout(tick, SAVE_SHEET_DELAY_MS);
      else reveal();
    };
    timer = setTimeout(tick, SAVE_SHEET_DELAY_MS);
    const before = this.quitReveal;
    this.quitReveal = reveal;
    const finished = work(halt.signal).then(
      (ok) => (ok ? ("saved" as const) : ("unsaved" as const)),
      () => "unsaved" as const,
    );
    try {
      const ended = await Promise.race([finished, chosen]);
      if (ended === "stay" || ended === "leave") halt.abort();
      return ended;
    } finally {
      clearTimeout(timer);
      over.abort();
      this.quitReveal = before;
    }
  }

  /** Moves the focus to the first button of the box that is on top, so that a key press reaches it. */
  private focusTopNotice(): void {
    this.noticeLayer.lastElementChild?.querySelector<HTMLElement>("button:not(:disabled)")?.focus();
  }

  /**
   * Waits for the page tool that is changing the document `doc` (any document when null) for a
   * moment. Resolves with true when no such tool is working any more, and with false when the
   * moment has passed or a request that waits as well asked for the question at once.
   */
  private async changeEnded(doc: number | null): Promise<boolean> {
    const ops = this.pageOps;
    const busy = () => (doc === null ? ops?.busy === true : ops?.busyOn(doc) === true);
    if (!ops || !busy()) return true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let asked!: () => void;
    const late = new Promise<false>((resolve) => {
      timer = setTimeout(() => resolve(false), this.deps.changeGraceMs ?? CHANGE_GRACE_MS);
      asked = () => resolve(false);
    });
    this.askAtOnce.add(asked);
    try {
      const ended = await Promise.race([ops.whenIdle().then(() => true as const), late]);
      return ended && !busy();
    } finally {
      clearTimeout(timer);
      this.askAtOnce.delete(asked);
    }
  }

  /**
   * A page tool is still changing a document that the user is closing or leaving the program with.
   * There is no Stop for such a change (it cannot be ended without ending the engine), so the user
   * chooses: wait for it, or leave now and lose the change and the unsaved changes of that document.
   */
  private async askAboutChange(tab: Tab, what: "close" | "quit"): Promise<"wait" | "leave"> {
    const leave = what === "close" ? "close the document" : "quit";
    // Copying pages out changes nothing in the document: only what is not saved is at stake.
    const copying = this.pageOps?.copyingOn(tab.doc) === true;
    const answer = await showNotice(this.noticeLayer, {
      title: copying ? `Pages are being copied out of "${tab.name}"` : `"${tab.name}" is still being changed`,
      detail: copying
        ? `If you ${leave} now, the copy is given up and the changes to this document that you have not saved are lost. To keep them, wait until the copy has finished, then ${leave}.`
        : `A change to its pages is under way. If you ${leave} now, that change and the changes to this document that you have not saved are lost. To keep them, wait until the change has finished, then ${leave}.`,
      buttons: [
        { id: "wait", label: "Wait", safe: true },
        { id: "leave", label: what === "close" ? "Close now" : "Quit now" },
      ],
    });
    return answer.button === "leave" ? "leave" : "wait";
  }

  /** Closes a tab at once, whatever it holds. The questions are asked by `requestClose`. */
  closeTab(id: number): void {
    const index = this.tabs.findIndex((t) => t.id === id);
    if (index < 0) return;
    const [tab] = this.tabs.splice(index, 1);
    this.saveNow(tab);
    clearTimeout(tab.saveTimer);
    // The pictures made for printing go with the document they show.
    if (this.printJob && (this.tabs.length === 0 || this.printJob.document === tab.doc)) {
      this.printJob.cancel();
      this.printJob.cleanup();
    }
    this.find.forget(tab.view);
    tab.annotator?.destroy();
    this.designer?.forget(tab.doc);
    this.pictures?.forget(tab.doc);
    tab.view.destroy();
    this.sidebar.forget(tab.doc);
    this.signatures.forget(tab.doc);
    void this.deps.api.close(tab.doc).catch(() => undefined);
    if (this.activeId === id) {
      this.activeId = null;
      const neighbour = this.tabs[index] ?? this.tabs[index - 1];
      if (neighbour) this.activate(neighbour.id);
    }
    this.syncChrome();
  }

  // ---- annotations -----------------------------------------------------------

  /** The annotations of a document, if the app process offers the calls for them. */
  private makeAnnotator(tab: Tab): Annotator | null {
    const api = this.deps.api;
    if (
      !api.listAnnotations ||
      !api.addMarkup ||
      !api.addNote ||
      !api.addInk ||
      !api.addStamp ||
      !api.updateAnnotation ||
      !api.removeAnnotation ||
      !api.restoreAnnotation
    ) {
      return null;
    }
    const annotator = new Annotator(tab.doc, tab.view, tab.history, api as AnnotatorApi, {
      popovers: this.popovers,
      announce: (text) => this.announce(text),
      ask: (options) => showNotice(this.noticeLayer, options),
      failed: (error) => void this.annotationFailed(tab, error),
      changed: () => {
        this.historyChanged(tab);
        if (this.active === tab) this.syncAnnotBar();
      },
      pageChanged: (page) => this.sidebar.pageChanged(tab.doc, page),
    });
    // Reading is the way a page is shown until the bar is opened.
    annotator.setReading(!this.annotOpen);
    return annotator;
  }

  /** A change to an annotation failed. A lost engine ends the tab; anything else is told and forgotten. */
  private async annotationFailed(tab: Tab, error: unknown): Promise<void> {
    if (!this.tabs.includes(tab)) return;
    const app = toAppError(error);
    if (isEngineLost(app)) {
      await this.documentLost(tab, app);
      return;
    }
    const text = annotationNotice(app, tab.name);
    await showNotice(this.noticeLayer, {
      title: text.title,
      detail: text.detail,
      buttons: [{ id: "ok", label: "OK", primary: true }],
    });
  }

  /** Says something to a screen reader, in the live region of the page. */
  private announce(text: string): void {
    this.announceFlip = !this.announceFlip;
    this.annotStatus.textContent = this.announceFlip ? text : `${text}\u00a0`;
  }

  /** Shows or hides the annotation bar. Hiding it puts the pointer back to picking. */
  private setAnnotating(open: boolean, focus = false): void {
    // The annotation tools and the form designer both take the pointer: one at a time.
    if (open && this.designer?.open) void this.setDesigning(false);
    if (open && this.pictures?.open) void this.setPicturing(false);
    this.annotOpen = open;
    if (!open) {
      for (const tab of this.tabs) tab.annotator?.setTool("select");
    }
    for (const tab of this.tabs) tab.annotator?.setReading(!open);
    this.syncAnnotBar();
    if (open && focus) this.annotbar.focusBar();
  }

  /** The box for making or picking a picture of a signature is open. */
  private pictureOpen = false;

  /**
   * Opens the box for a picture of a signature, and when a picture is made or picked, switches the
   * tool on so that the next click on a page places it. It does nothing while the pages of the
   * document are being changed, or while the box is already open.
   */
  private async openSignature(): Promise<void> {
    const tab = this.active;
    const annotator = tab?.annotator;
    if (!tab || !annotator || this.pictureOpen) return;
    if (!this.annotOpen) this.setAnnotating(true);
    if (annotator.blockedReason !== null) {
      this.announce(annotator.blockedReason);
      return;
    }
    this.pictureOpen = true;
    try {
      const answer = await askSignaturePicture({ layer: this.noticeLayer, tools: this.pictureTools() });
      if (!answer || !this.tabs.includes(tab)) return;
      annotator.setSignature(answer.picture);
      if (this.active === tab) tab.view.element.focus({ preventScroll: true });
    } finally {
      this.pictureOpen = false;
    }
  }

  /** What the box for a picture of a signature uses: the kept signatures, and the image functions of the window. */
  private pictureTools(): PictureTools {
    const api = this.deps.api;
    const store =
      api.listSignatureMarks && api.addSignatureMark && api.renameSignatureMark && api.deleteSignatureMark
        ? {
            list: () => api.listSignatureMarks!(),
            add: (name: string, body: SavedBody) => api.addSignatureMark!(name, body),
            rename: (id: string, name: string) => api.renameSignatureMark!(id, name),
            remove: (id: string) => api.deleteSignatureMark!(id),
          }
        : null;
    return {
      store,
      decode: this.deps.pictureTools?.decode ?? decodeImage,
      encodePng: this.deps.pictureTools?.encodePng ?? encodePng,
      scale: this.deps.pictureTools?.scale ?? scaleImage,
      measure: this.deps.pictureTools?.measure ?? measureTyped,
    };
  }

  /** Asks, and then forgets every signature that was kept for later. Pictures already on pages stay. */
  private async forgetSignatures(): Promise<void> {
    this.menu.close();
    const answer = await showNotice(this.noticeLayer, {
      title: PICTURE_WORDS.forgetTitle,
      detail: PICTURE_WORDS.forgetDetail,
      buttons: [
        { id: "cancel", label: "Keep them", safe: true },
        { id: "forget", label: "Forget signatures", primary: true },
      ],
    });
    if (answer.button !== "forget") return;
    try {
      await this.deps.api.clearSignatureMarks?.();
    } catch {
      await showNotice(this.noticeLayer, {
        title: "The saved signatures were not forgotten",
        detail: "They could not be removed from this computer. Nothing was changed.",
        buttons: [{ id: "ok", label: "OK", primary: true }],
      });
    }
  }

  /** Picks a tool from the keyboard: the bar opens if it was closed. */
  private chooseTool(tool: Tool): void {
    const annotator = this.active?.annotator;
    if (!annotator) return;
    if (tool === "signature") {
      void this.openSignature();
      return;
    }
    if (!this.annotOpen) this.setAnnotating(true);
    if (tool === "stamp" && annotator.tool === "stamp") {
      this.annotbar.openStampMenu();
      return;
    }
    annotator.setTool(tool);
    this.active?.view.element.focus({ preventScroll: true });
  }

  /** Brings the annotation bar in step with the document in front. */
  private syncAnnotBar(): void {
    const tab = this.active;
    const annotator = tab?.annotator ?? null;
    const picked = annotator?.current ?? null;
    this.annotbar.render({
      open: this.annotOpen,
      enabled: annotator !== null,
      tool: annotator?.tool ?? "select",
      color: annotator?.color ?? PALETTE[0].rgba,
      penWidth: annotator?.penWidth ?? PEN_WIDTHS[1].width,
      stamp: annotator?.stamp ?? "approved",
      note: annotator?.blockedReason ?? annotator?.pickedReason ?? null,
      blocked: annotator?.blockedReason != null,
      canEditText: picked?.can.editText ?? false,
      canRemove: picked?.can.remove ?? false,
      canUndo: tab?.history.canUndo ?? false,
      canRedo: tab?.history.canRedo ?? false,
      undoLabel: tab?.history.undoLabel ?? null,
      redoLabel: tab?.history.redoLabel ?? null,
    });
    this.syncDesignBar();
    this.syncPictureBar();
    this.redactor?.follow();
    this.syncRedactBar();
  }

  /** Opens or closes redaction ("Redact"). Opening it closes the other tools that take the pointer. */
  private async setRedacting(open: boolean): Promise<void> {
    const redactor = this.redactor;
    if (!redactor) return;
    if (open && this.active?.signedHere) {
      await this.tellSigned("redaction");
      return;
    }
    if (open) {
      if (this.annotOpen) this.setAnnotating(false);
      if (this.designer?.open) await this.setDesigning(false);
      if (this.pictures?.open) await this.setPicturing(false);
      redactor.openMode();
    } else {
      redactor.closeMode();
    }
    this.syncRedactBar();
    if (open && redactor.open) this.redactbar.focusBar();
  }

  /** Marks every hit of the search in the document in front for redaction ("Redact all hits"). */
  redactHits(marks: { page: number; rect: [number, number, number, number] }[]): number {
    const redactor = this.redactor;
    if (!redactor || this.active?.signedHere) return 0;
    if (!redactor.open) void this.setRedacting(true);
    const n = redactor.addMarks(marks);
    this.syncRedactBar();
    return n;
  }

  /** Brings the bar of redaction in step with the document in front. */
  private syncRedactBar(): void {
    const r = this.redactor;
    this.redactbar.render({
      available: r !== null,
      open: r?.open ?? false,
      enabled: r !== null && this.active !== null,
      marks: r?.currentMarks.length ?? 0,
      canPreview: r?.canPreview ?? false,
      canApply: r?.canApply ?? false,
      offersFlatten: r?.offersFlatten ?? false,
      offersClear: r?.offersClear ?? false,
      flatten: r?.flattenRefused ?? false,
      clearFields: r?.clearSharedFields ?? false,
      partial: r?.partial ?? true,
      offersForeign: r?.offersForeign ?? false,
      foreign: r?.foreign ?? "keep",
      alsoOffer: r?.alsoOffer ?? null,
      note: r?.note ?? null,
    });
  }

  /** Opens or closes the form designer ("Edit form"). Opening it closes the annotation bar. */
  private async setDesigning(open: boolean): Promise<void> {
    const designer = this.designer;
    if (!designer) return;
    if (open && this.active?.signedHere) {
      await this.tellSigned("the form tools");
      return;
    }
    if (open) {
      if (this.annotOpen) this.setAnnotating(false);
      if (this.pictures?.open) await this.setPicturing(false);
      if (this.redactor?.open) await this.setRedacting(false);
      await designer.openMode();
    } else {
      await designer.closeMode();
    }
    this.syncDesignBar();
    if (open && designer.open) this.designbar.focusBar();
  }

  /** The document in front, as the picture tools see it, or null. */
  private pictureTarget(tab: Tab | null) {
    return tab
      ? { doc: tab.doc, name: tab.name, view: tab.view, history: tab.history, pages: tab.sidebarDoc.pages, signed: tab.signedHere }
      : null;
  }

  /** Opens or closes the picture tools ("Edit pictures"). Opening them closes the annotation bar and the form designer. */
  private async setPicturing(open: boolean): Promise<void> {
    const pictures = this.pictures;
    if (!pictures) return;
    if (open && this.active?.signedHere) {
      await this.tellSigned("the picture tools");
      return;
    }
    if (open) {
      if (this.annotOpen) this.setAnnotating(false);
      if (this.designer?.open) await this.setDesigning(false);
      if (this.redactor?.open) await this.setRedacting(false);
      pictures.openMode();
    } else {
      pictures.closeMode();
    }
    this.syncPictureBar();
    if (open && pictures.open) this.picturebar.focusBar();
  }

  /** Brings the bar of the picture tools in step with the document in front. */
  private syncPictureBar(): void {
    const pictures = this.pictures;
    const tab = this.active;
    this.picturebar.render({
      available: pictures !== null,
      open: pictures?.open ?? false,
      enabled: pictures !== null && tab !== null,
      canReplace: pictures?.canReplace ?? false,
      canRemove: pictures?.canRemove ?? false,
      canUndo: tab?.history.canUndo ?? false,
      canRedo: tab?.history.canRedo ?? false,
      undoLabel: tab?.history.undoLabel ?? null,
      redoLabel: tab?.history.redoLabel ?? null,
      note: pictures?.note ?? null,
    });
  }

  /** Brings the bar of the form designer in step with the document in front. */
  private syncDesignBar(): void {
    const designer = this.designer;
    const tab = this.active;
    this.designbar.render({
      available: designer !== null,
      open: designer?.open ?? false,
      enabled: designer !== null && tab !== null,
      tool: designer?.tool ?? "select",
      canRemove: designer?.canRemove ?? false,
      canUndo: tab?.history.canUndo ?? false,
      canRedo: tab?.history.canRedo ?? false,
      undoLabel: tab?.history.undoLabel ?? null,
      redoLabel: tab?.history.redoLabel ?? null,
      note: designer?.hint ? designer.hint : null,
    });
  }

  /** The engine of one document stopped and took the document with it. The other tabs carry on. */
  private async documentLost(tab: Tab, error: AppErrorLike): Promise<void> {
    if (!this.tabs.includes(tab)) return;
    const lostChanges = this.isDirty(tab);
    this.closeTab(tab.id);
    const text = describeError(error, tab.name);
    const answer = await showNotice(this.noticeLayer, {
      title: text.title,
      detail: lostChanges ? `${text.detail} The changes that were not saved are lost.` : text.detail,
      buttons: [
        { id: "close", label: "Close" },
        { id: "retry", label: "Open the file again", primary: true },
      ],
    });
    if (answer.button === "retry") await this.openPath(tab.path);
  }

  /**
   * The engine of a document found that the file it reads from has other bytes than the ones the
   * signatures were checked on, or that a read of it failed, and refused to draw or read from it.
   * What was found is dropped at once, whatever the tab shows.
   */
  private sourceChanged(doc: number, why: StaleReason): void {
    if (this.tabs.some((t) => t.doc === doc)) this.signatures.invalidate(doc, why);
  }

  // ---- changes that are not saved ---------------------------------------------

  /** The history of a tab changed: tell the app process if the document turned dirty or clean. */
  private historyChanged(tab: Tab): void {
    if (!this.tabs.includes(tab)) return;
    // Any change of the document (an edit, an undo, a save) means the tab no longer holds the
    // file whose signatures were checked.
    this.signatures.invalidate(tab.doc);
    const dirty = this.isDirty(tab);
    if (dirty !== tab.dirtyTold) {
      tab.dirtyTold = dirty;
      // If the app process does not get to know, the next change tries again.
      this.deps.api.setDirty(tab.doc, dirty).catch(() => {
        tab.dirtyTold = !dirty;
      });
    }
    this.drawTabs();
    this.drawTitle();
    if (this.active === tab) this.syncAnnotBar();
    if (dirty) void this.pinMissed(tab);
  }

  /**
   * After the first change of a document the engine keeps a copy of its file in memory, so that a
   * change of the file on the disk can no longer cost the changes made here. A file over 512 MB is
   * not kept, nor one for which memory is short: the reader hears that once for the tab.
   */
  private async pinMissed(tab: Tab): Promise<void> {
    if (tab.pinAsked || !this.deps.api.pinState) return;
    tab.pinAsked = true;
    let pinned: boolean;
    try {
      pinned = await this.deps.api.pinState(tab.doc);
    } catch {
      // Asked again after the next change.
      tab.pinAsked = false;
      return;
    }
    if (pinned || !this.tabs.includes(tab)) return;
    await showNotice(this.noticeLayer, {
      title: PIN_MISSED_TITLE,
      detail: pinMissedDetail(tab.name),
      buttons: [{ id: "ok", label: "OK", primary: true }],
    });
  }

  /** Saves the document that is shown, if it has changes. Resolves with true when nothing is left unsaved. */
  async saveActive(): Promise<boolean> {
    const tab = this.active;
    if (!tab) return true;
    if (tab.view.hasPendingFormInput) await this.flushForms([tab]);
    // History turns dirty only when a change ends, so a document that a tool is changing right now
    // still goes on: the save waits for the change, or says that it is under way.
    if (!this.tabs.includes(tab) || (!this.isDirty(tab) && !this.pageOps?.busyOn(tab.doc))) return true;
    return this.saveTab(tab, false);
  }

  /** Saves a copy of the document that is shown under a name the user chooses; the tab follows the copy. */
  async saveActiveAs(): Promise<boolean> {
    const tab = this.active;
    if (!tab || tab.view.pageCount === 0) return false;
    if (tab.view.hasPendingFormInput) await this.flushForms([tab]);
    if (!this.tabs.includes(tab)) return false;
    return this.saveTab(tab, true);
  }

  /**
   * A save the reader asked for with a button or a key. A second press on the same tab while the
   * first is still being answered (a dialog open, a question on the screen) does nothing: it would
   * ask again, and would open a second dialog after the first was cancelled. The exception is a
   * Save pressed after the document changed since the running save began: it is let through and
   * waits for the running save. A press on another tab is a save of its own. Resolves with false
   * when ignored.
   */
  private async saveFromUser(asCopy: boolean): Promise<boolean> {
    const tab = this.active;
    const running = tab ? this.savingByUser.get(tab) : undefined;
    if (tab && running) {
      const changed = tab.saving !== null && (tab.history.revision !== tab.savingFrom || tab.view.hasPendingFormInput);
      if (asCopy || running.asCopy || !changed) return false;
    }
    const entry = running ?? { asCopy, count: 0 };
    entry.count++;
    if (tab) this.savingByUser.set(tab, entry);
    try {
      await (asCopy ? this.saveActiveAs() : this.saveActive());
    } finally {
      entry.count--;
      if (tab && entry.count === 0 && this.savingByUser.get(tab) === entry) this.savingByUser.delete(tab);
    }
    return true;
  }

  /**
   * Saves every document that has changes, except `given`, a document the user gave up (its change
   * was under way when the program was left). Resolves with true when all were saved.
   */
  async saveAllChanges(halt?: AbortSignal, given?: Tab): Promise<boolean> {
    if (this.tabs.some((t) => t.view.hasPendingFormInput)) await this.flushForms();
    for (const tab of this.tabs.filter((t) => this.isDirty(t) && t !== given)) {
      // The user stopped waiting: what is running finishes, but no other document is begun.
      if (halt?.aborted) return false;
      if (!(await this.saveTab(tab, false))) return false;
    }
    return true;
  }

  /**
   * Saves one document, in place or as a copy, and asks what the save asks: whether to go on when
   * the file was changed by something else since it was opened, and when the document is signed
   * (a save breaks a signature). A failure is told to the user. Resolves with true when saved.
   */
  private async saveTab(tab: Tab, asCopy: boolean): Promise<boolean> {
    // A page tool that is still changing this document would make the bytes of the save those of no
    // one state. A change that ends in a moment is waited for; for a long one the user is told. A
    // tool that works on another document does not matter: each document has an engine of its own.
    if (this.pageOps?.busyOn(tab.doc) && !(await this.changeEnded(tab.doc))) {
      if (this.pageOps.busyOn(tab.doc)) {
        const copying = this.pageOps.copyingOn(tab.doc);
        await showNotice(this.noticeLayer, {
          title: copying ? `Pages are being copied out of "${tab.name}"` : `"${tab.name}" is being changed`,
          detail: copying
            ? "The document cannot be saved while its pages are being copied out. Save again when the copy has finished."
            : "A change to its pages is under way, and a save would not write the document as it will be. Save again when the change has finished.",
          buttons: [{ id: "ok", label: "OK", primary: true }],
        });
        return false;
      }
    }
    // Text a field refused is not in the document: a file written now would leave it out and the tab
    // would look saved. Nothing is written until the reader has dealt with the text.
    if (tab.view.hasRefusedFormInput) {
      await this.tellRefusedField(tab);
      return false;
    }
    // What is under way is done first (an open box of a note is saved, running changes finish),
    // so that the file holds what the window shows.
    await tab.annotator?.flush();
    // The change that was waited for may have left nothing to save (it failed, or it was undone).
    if (!asCopy && !this.isDirty(tab)) return true;
    // A save that is running is waited for, and then the state is looked at again: it may have
    // saved everything, or an edit may have come after it.
    while (tab.saving) {
      await tab.saving.catch(() => false);
      if (!asCopy && !this.isDirty(tab)) return true;
    }
    tab.savingFrom = tab.history.revision;
    const running = this.writeTab(tab, asCopy);
    tab.saving = running;
    try {
      return await running;
    } finally {
      tab.saving = null;
    }
  }

  /**
   * Does one save. Resolves with true only when the document has nothing unsaved afterwards: a
   * save marks as saved the revision it wrote, so an edit made while the file was written (or one
   * that pushed the oldest edit out of the history) keeps the document dirty and the answer is no.
   * Only the window clears the dirty state; the app process is told when that happens.
   */
  private async writeTab(tab: Tab, asCopy: boolean): Promise<boolean> {
    const began = tab.history.revision;
    // The engine is not changed while the file is written; changes made meanwhile wait.
    const release = tab.annotator?.hold();
    const releaseDesign = this.designer?.hold(tab.doc);
    let saved: SavedFile | null;
    try {
      // A document with no file of its own is saved under a name chosen for it.
      saved = asCopy || tab.untitled ? await this.runSaveAs(tab, false) : await this.runSave(tab);
    } finally {
      release?.();
      releaseDesign?.();
    }
    if (!saved) return false;
    // The file that was written is not the one the signatures were checked on, whatever the tab
    // shows from now on. This comes before anything else is done with the tab.
    this.signatures.invalidate(tab.doc);
    // So is the verdict of any other tab that was open on the file this save replaced.
    for (const other of saved.replaced ?? []) {
      if (other !== tab.doc && this.tabs.some((t) => t.doc === other)) this.signatures.invalidate(other, "file_changed");
    }
    tab.history.markSaved(began);
    if (saved.path !== tab.path || saved.name !== tab.name) {
      // The tab follows the copy, which is not the signed file: it can be changed again.
      if (tab.signedHere && saved.path !== tab.path) {
        tab.signedHere = false;
        tab.view.holdEdits(false);
        tab.annotator?.setHeld(false);
        if (this.active === tab) this.syncAnnotBar();
      }
      tab.path = saved.path;
      tab.name = saved.name;
      tab.untitled = false;
      this.syncChrome();
    }
    return !this.isDirty(tab);
  }

  private async tellRefusedField(tab: Tab, action: "save" | "pages" = "save"): Promise<void> {
    const [first, ...others] = tab.view.refusedFormFields;
    const where = first ? `The field "${first.label}" on page ${first.page + 1}` : "A field";
    const more =
      others.length === 0
        ? ""
        : ` ${others.length === 1 ? "One other field has" : `${others.length} other fields have`} the same problem.`;
    const answer = await showNotice(this.noticeLayer, {
      title: "A field has text that could not be added",
      detail: `${action === "save" ? `"${tab.name}" was not saved.` : `The pages of "${tab.name}" were not changed.`} ${where} holds text that is too long for the document, so that text is not in it.${more} Shorten the text, or press Escape in the field to put back what the document has, then ${action === "save" ? "save" : "change the pages"} again.`,
      buttons: first
        ? [
            { id: "ok", label: "OK" },
            { id: "go", label: "Go to the field", primary: true },
          ]
        : [{ id: "ok", label: "OK", primary: true }],
    });
    if (answer.button !== "go" || !first || !this.tabs.includes(tab)) return;
    if (this.active !== tab) this.activate(tab.id);
    tab.view.revealFormField(first.page, first.index);
  }

  private async runSave(tab: Tab): Promise<SavedFile | null> {
    let overwrite = false;
    let allowSigned = false;
    for (;;) {
      try {
        return await this.deps.api.save(tab.doc, overwrite, allowSigned);
      } catch (e) {
        const error = toAppError(e);
        if (error.code === "save_signed" && !allowSigned) {
          const answer = await this.askSigned(tab);
          if (answer === "copy") return this.runSaveAs(tab, true);
          if (answer !== "anyway") return null;
          allowSigned = true;
        } else if (error.code === "save_changed" && !overwrite) {
          const answer = await this.askChanged(tab);
          if (answer === "copy") return this.runSaveAs(tab, allowSigned);
          if (answer !== "overwrite") return null;
          overwrite = true;
        } else if (COPY_REMEDY.has(error.code)) {
          // A copy is the way out: the file stays as it is, the work goes to another file.
          if ((await this.askCopy(tab, error)) !== "copy") return null;
          return this.runSaveAs(tab, allowSigned);
        } else {
          await this.saveFailed(tab, error);
          return null;
        }
      }
    }
  }

  /** `allowSigned`: the user already agreed that the signature breaks (a copy was their choice). */
  private async runSaveAs(tab: Tab, allowSigned: boolean): Promise<SavedFile | null> {
    for (;;) {
      try {
        const saved = await this.deps.api.saveAs(tab.doc, allowSigned);
        if (saved?.touched) {
          // One calm line: nothing is wrong with the copy, but the user should know what it holds.
          void showNotice(this.noticeLayer, {
            title: "The file was touched since it was opened",
            detail: `"${tab.name}" got a new time of change while it was open. "${saved.name}" holds what Patient Partridge had read of it, and the original was not replaced.`,
            buttons: [{ id: "ok", label: "OK", primary: true }],
          });
        }
        return saved;
      } catch (e) {
        const error = toAppError(e);
        if (error.code === "save_signed" && !allowSigned) {
          // A copy keeps the signed file as it is, and the copy is the changed document.
          const answer = await this.askSigned(tab, true);
          if (answer !== "anyway") return null;
          allowSigned = true;
          continue;
        }
        await this.saveFailed(tab, error);
        return null;
      }
    }
  }

  private async askSigned(tab: Tab, copy = false): Promise<"copy" | "anyway" | "cancel"> {
    // The file that was signed here is never saved over: only a copy is offered.
    if (tab.signedHere && !copy) {
      const only = await showNotice(this.noticeLayer, {
        title: CERT_WORDS.signedTitle,
        detail: CERT_WORDS.signedSaveOnlyCopy(tab.name),
        buttons: [
          { id: "cancel", label: "Cancel", safe: true },
          { id: "copy", label: "Save a copy…", primary: true },
        ],
      });
      return only.button === "copy" ? "copy" : "cancel";
    }
    const answer = await showNotice(this.noticeLayer, {
      title: "This document is signed",
      detail: copy
        ? `"${tab.name}" has a digital signature. Saving writes the document out again, and that breaks the signature: programs that check it will say the document was changed after it was signed.`
        : `"${tab.name}" has a digital signature. Saving writes the document out again, and that breaks the signature: programs that check it will say the document was changed after it was signed. A copy leaves the signed file as it is.`,
      buttons: [
        { id: "cancel", label: "Cancel", safe: true },
        ...(copy ? [] : [{ id: "copy", label: "Save a copy…", primary: true }]),
        { id: "anyway", label: copy ? "Save and break the signature" : "Save anyway", primary: copy },
      ],
    });
    return answer.button === "copy" || answer.button === "anyway" ? answer.button : "cancel";
  }

  /** The save cannot replace this file, for a reason a copy gets round. */
  private async askCopy(tab: Tab, error: AppErrorLike): Promise<"copy" | "cancel"> {
    const text = describeError(error, tab.name);
    const answer = await showNotice(this.noticeLayer, {
      title: text.title,
      detail: text.detail,
      buttons: [
        { id: "cancel", label: "Cancel", safe: true },
        { id: "copy", label: "Save a copy…", primary: true },
      ],
    });
    return answer.button === "copy" ? "copy" : "cancel";
  }

  private async askChanged(tab: Tab): Promise<"copy" | "overwrite" | "cancel"> {
    const answer = await showNotice(this.noticeLayer, {
      title: "The file was changed by something else",
      detail: `"${tab.name}" was changed on the disk after you opened it. If you save, your version replaces those changes. A copy keeps both.`,
      buttons: [
        { id: "cancel", label: "Cancel", safe: true },
        { id: "copy", label: "Save a copy…", primary: true },
        // Never over the file that was signed here: that file is the signature.
        ...(tab.signedHere ? [] : [{ id: "overwrite", label: "Replace the file" }]),
      ],
    });
    return answer.button === "copy" || answer.button === "overwrite" ? answer.button : "cancel";
  }

  private async saveFailed(tab: Tab, error: AppErrorLike): Promise<void> {
    // The engine of the document is gone: so are the changes, and the tab with them.
    if (isEngineLost(error)) {
      await this.documentLost(tab, error);
      return;
    }
    const text = describeError(error, tab.name);
    await showNotice(this.noticeLayer, {
      title: text.title,
      detail: text.detail,
      buttons: [{ id: "ok", label: "OK", primary: true }],
    });
  }

  /**
   * The app asks the window to close: the user used the close button of the window, or quit. With
   * changes that are not saved the user is asked first. Quitting goes on only when every change
   * was saved or given up.
   */
  async requestQuit(): Promise<void> {
    if (this.quitting) {
      // Asked again while the first request is still at work (a question, or a save that takes
      // long): it must not look as if nothing happened, so the box that answers it is brought up.
      this.quitReveal?.();
      return;
    }
    this.quitting = true;
    this.quitReveal = () => this.focusTopNotice();
    try {
      // A page tool that is still working makes a document dirty when it is done: its change must
      // not be missed because the answer had not come yet. A change that ends in a moment is waited
      // for. One that takes long is put to the user: wait, or quit now and lose the change and the
      // unsaved changes of that document. The other documents are asked about as usual.
      let given: Tab | undefined;
      const ops = this.pageOps;
      if (ops?.busy) {
        const working = this.tabs.find((t) => t.doc === ops.busyDoc);
        this.quitReveal = () => {
          for (const ask of this.askAtOnce) ask();
          this.focusTopNotice();
        };
        const ended = await this.changeEnded(null);
        this.quitReveal = () => this.focusTopNotice();
        if (!ended && working && this.tabs.includes(working) && ops.busy) {
          if ((await this.askAboutChange(working, "quit")) === "wait") {
            await this.deps.api.stayOpen().catch(() => undefined);
            return;
          }
          // The change may have ended while the question was open; then it counts like any other.
          if (ops.busy) given = working;
        }
      }
      if (this.tabs.some((t) => t.view.hasPendingFormInput)) await this.flushForms();
      const dirty = this.tabs.filter((t) => this.isDirty(t) && t !== given);
      if (dirty.length === 0) {
        await this.deps.api.quitApp();
        return;
      }
      const names = dirty.slice(0, 5).map((t) => `"${t.name}"`);
      if (dirty.length > 5) names.push(`and ${dirty.length - 5} more`);
      const answer = await showNotice(this.noticeLayer, {
        title:
          dirty.length === 1 ? `Save changes to "${dirty[0].name}"?` : `Save changes to ${dirty.length} documents?`,
        detail: `${dirty.some((t) => t.view.hasRefusedFormInput) ? `${REFUSED_FIELD_DETAIL} ` : ""}${
          dirty.length === 1
            ? "If you quit without saving, the changes you made are lost."
            : `${names.join(", ")} have changes that are not saved. If you quit without saving, they are lost.`
        }`,
        buttons: [
          { id: "cancel", label: "Cancel", safe: true },
          { id: "discard", label: "Quit without saving" },
          { id: "save", label: "Save and quit", primary: true },
        ],
      });
      if (answer.button === "discard") {
        await this.deps.api.quitApp();
        return;
      }
      if (answer.button === "save") {
        const ended = await this.waitForSave((halt) => this.saveAllChanges(halt, given), {
          title: dirty.length === 1 ? `Saving "${dirty[0].name}"…` : `Saving ${dirty.length} documents…`,
          detail: SAVE_SLOW_DETAIL,
          leave: "Quit without saving",
        });
        if (ended === "saved" || ended === "leave") {
          await this.deps.api.quitApp();
          return;
        }
      }
      await this.deps.api.stayOpen().catch(() => undefined);
    } finally {
      this.quitting = false;
      this.quitReveal = null;
    }
  }

  private async undoActive(): Promise<void> {
    await this.stepHistory("undo");
  }

  private async redoActive(): Promise<void> {
    await this.stepHistory("redo");
  }

  private async stepHistory(direction: "undo" | "redo"): Promise<void> {
    const tab = this.active;
    // The file that was signed here has nothing to take back, and nothing to make again.
    if (!tab || tab.saving || this.pageOps?.busy || tab.signedHere) return;
    const run = async (): Promise<void> => {
      // A form change that is on its way is part of the history first: Undo takes back that one,
      // not the one before it.
      await tab.view.flushForms().catch(() => undefined);
      await (direction === "undo" ? tab.history.undo() : tab.history.redo());
    };
    try {
      // After the changes asked for before it, and before the ones asked for later.
      await (tab.annotator ? tab.annotator.sequenced(run) : run());
    } catch (e) {
      const error = toAppError(e);
      // A field holds text that was refused: the reader was told, and the history stays where it was.
      if (error.code === REFUSED_FIELD_CODE) return;
      // The engine of the document was lost: the tab is closed (by the page tools, which told the
      // user what that means for the changes that were not saved, or here, as for any other change).
      if (isEngineLost(error)) {
        await this.documentLost(tab, error);
        return;
      }
      const behind = direction === "undo" ? tab.history.undoDepth - 1 : tab.history.redoDepth - 1;
      await showNotice(this.noticeLayer, undoFailure(error, direction, tab.name, Math.max(0, behind)));
    }
  }

  // ---- remembered positions --------------------------------------------------

  private scheduleSave(tab: Tab): void {
    clearTimeout(tab.saveTimer);
    tab.saveTimer = setTimeout(() => this.saveNow(tab), this.positionDelay);
  }

  private saveNow(tab: Tab): void {
    clearTimeout(tab.saveTimer);
    tab.saveTimer = undefined;
    if (tab.view.pageCount === 0 || tab.untitled) return;
    const place = tab.view.getPosition();
    if (tab.forgottenAt) {
      // The reader asked to forget positions: a file that was open at that moment is written down
      // again only after the reader has really moved in it.
      if (samePlace(tab.forgottenAt, place)) return;
      tab.forgottenAt = null;
    }
    void this.deps.api.setPosition(tab.path, place).catch(() => undefined);
  }

  private saveAll(): void {
    for (const tab of this.tabs) this.saveNow(tab);
  }

  private async forgetPositions(): Promise<void> {
    this.menu.close();
    const answer = await showNotice(this.noticeLayer, {
      title: "Forget remembered positions?",
      detail:
        "Patient Partridge remembers where you stopped reading in each file, on this computer only. Forgetting them opens every file at the top again. The list of tabs to reopen at the next start is cleared too, and starts again with the tabs that are open when you next open or close one.",
      buttons: [
        { id: "cancel", label: "Keep them", safe: true },
        { id: "forget", label: "Forget positions", primary: true },
      ],
    });
    if (answer.button !== "forget") return;
    // Nothing may write a position back after this, also not the files that are open now: closing
    // a tab, choosing another one or hiding the window all save the place of a tab.
    for (const tab of this.tabs) {
      clearTimeout(tab.saveTimer);
      tab.saveTimer = undefined;
      tab.forgottenAt = tab.view.getPosition();
    }
    // The list of tabs goes with the positions, also the files that could not be reached.
    this.kept = [];
    await this.deps.api.clearPositions().catch(() => undefined);
  }

  // ---- reopening the tabs ----------------------------------------------------

  /** Remembers which tabs are open, in order, and which one is in view. Paths only. */
  private saveSession(): void {
    if (this.sessionHeld || !this.reopenTabs) return;
    // A document with no file of its own cannot be opened again.
    const files = this.tabs.filter((t) => !t.untitled);
    const open = files.map((t) => t.path);
    const active = files.findIndex((t) => t.id === this.activeId);
    // The files that could not be reached stay at the end of the list for one more start.
    const failed = this.kept.filter((p) => !open.includes(p));
    const paths = [...open, ...failed];
    const key = JSON.stringify([paths, active, failed]);
    if (key === this.lastSession) return;
    this.lastSession = key;
    void this.deps.api.saveSession(paths, active >= 0 ? active : null, failed).catch(() => {
      this.lastSession = null;
    });
  }

  private initReopenSetting(): void {
    const toggle = byId<HTMLButtonElement>(this.root, "reopen-tabs");
    const show = () => toggle.setAttribute("aria-checked", String(this.reopenTabs));
    show();
    void this.deps.api
      .getReopenTabs()
      .then((on) => {
        this.reopenTabs = on;
        show();
      })
      .catch(() => undefined);
    toggle.addEventListener("click", () => void this.toggleReopen(show));
  }

  private async toggleReopen(show: () => void): Promise<void> {
    const wanted = !this.reopenTabs;
    this.reopenTabs = wanted;
    // Turning it off deletes the list, so turning it on again must write the list afresh.
    this.lastSession = null;
    show();
    try {
      await this.deps.api.setReopenTabs(wanted);
    } catch {
      await showNotice(this.noticeLayer, {
        title: "The setting was not saved",
        detail:
          "Patient Partridge could not write the setting to this computer. It holds until the app closes, then it goes back to what it was.",
        buttons: [{ id: "ok", label: "OK", primary: true }],
      });
    }
    this.saveSession();
  }

  // ---- colour theme ----------------------------------------------------------

  private initTheme(): void {
    const storage = this.deps.storage ?? null;
    const apply = (value: string) => {
      const pref = parseTheme(value);
      applyTheme(this.root.documentElement, pref);
      return pref;
    };
    const current = loadTheme(storage);
    apply(current);
    const radios = this.root.querySelectorAll<HTMLInputElement>('#theme-choice input[name="theme"]');
    for (const radio of radios) {
      radio.checked = radio.value === current;
      radio.addEventListener("change", () => {
        if (!radio.checked) return;
        saveTheme(storage, apply(radio.value));
      });
    }
    if (radios.length !== THEME_CHOICES.length) throw new Error("the menu lacks a theme choice");
  }

  // ---- toolbar and tabs ------------------------------------------------------

  /** Brings the tab strip, the toolbar, the title and the empty state in step with the tabs. */
  private syncChrome(saveTabs = true): void {
    // Every change of the tabs (opened, closed, brought to the front) ends here.
    if (saveTabs) this.saveSession();
    const active = this.active;
    this.drawTabs();
    this.empty.hidden = this.tabs.length > 0;
    this.setControlsEnabled(active !== null);
    this.sidebar.setDocument(active?.sidebarDoc ?? null);
    this.signatures.setDocument(active?.doc ?? null);
    this.find.setTarget(active ? { doc: active.doc, view: active.view } : null);
    this.selectionProxy.textContent = "";
    this.syncAnnotBar();
    if (!active) {
      this.pageInput.value = "";
      this.pageTotal.textContent = "";
      this.syncScrubLine();
      this.drawTitle();
      this.buildZoomOptions(null);
      return;
    }
    this.pageTotal.textContent = `/ ${active.view.pageCount}`;
    this.syncScrubLine();
    this.drawTitle();
    this.showZoom(active.view.zoomValue, active.view.zoomMode);
    this.showCurrentPage();
  }

  /** Draws the tab strip: one tab for each document, with a dot on those with unsaved changes. */
  private drawTabs(): void {
    this.tabStrip.render(
      this.tabs.map((t) => ({ id: t.id, title: t.name, path: t.path, dirty: this.isDirty(t) })),
      this.activeId,
    );
  }

  /**
   * The name of the app in the window title: the product name the build was made with, so that a
   * build with another product name (the beta) says so. Without it the title says "Patient Partridge".
   */
  setAppName(name: string | null | undefined): void {
    const next = name?.trim() || APP_NAME;
    if (next === this.appName) return;
    this.appName = next;
    this.drawTitle();
  }

  private drawTitle(): void {
    this.syncSaveButtons();
    const active = this.active;
    if (!active) {
      this.deps.setWindowTitle(this.appName);
      return;
    }
    this.deps.setWindowTitle(`${this.isDirty(active) ? "\u2022 " : ""}${active.name} - ${this.appName}`);
  }

  /** Save is there when the document in front has changes; Save a copy whenever a document is open. */
  private syncSaveButtons(): void {
    const active = this.active;
    byId<HTMLButtonElement>(this.root, "save-button").disabled = !active || !this.isDirty(active);
    byId<HTMLButtonElement>(this.root, "save-copy-button").disabled = !active || active.view.pageCount === 0;
    // Signing with a certificate: only where the app process offers all of it.
    const api = this.deps.api;
    const signButton = byId<HTMLButtonElement>(this.root, "sign-button");
    signButton.hidden = !(api.signPickCertificate && api.signLoadCertificate && api.signDocument);
    signButton.disabled = !active || active.view.pageCount === 0 || this.signOpen;
    const scrubButton = byId<HTMLButtonElement>(this.root, "scrub-button");
    scrubButton.hidden = !(api.scrubSurvey && api.scrubApply);
    scrubButton.disabled = !active || active.view.pageCount === 0 || this.scrubOpen || active.signedHere;
  }

  private scrubOpen = false;

  /** The line under the toolbar that says that hidden-data removal stays active for the document in front. */
  private syncScrubLine(): void {
    const line = this.root.getElementById("scrub-line");
    if (!line) return;
    const tab = this.active;
    const notes = tab?.flattenNotes ?? [];
    const on = (tab?.scrubbed ?? false) || notes.length > 0;
    line.hidden = !on;
    const text = this.root.getElementById("scrub-text");
    const words = [
      ...notes,
      tab?.scrubbed ? `Hidden data was removed from this document. ${STAYS_ACTIVE}` : FLATTEN_STAYS_ACTIVE,
    ].join(" ");
    // Set only when it changes: the line is a live region, and a screen reader reads it again at
    // every change (not at every switch of tabs).
    if (text && on && text.textContent !== words) text.textContent = words;
  }

  /**
   * Removes hidden data from the document in front ("Fjern skjulte data"): the engine counts what
   * the document holds, the person ticks what goes, and the engine takes it out in one rewrite of
   * the document. The steps back before it are gone (they would bring the data back), the document
   * counts as changed, and every save of it is checked against what was removed (in the app
   * process). Changes under way are made first, as before a page tool.
   */
  async removeHiddenData(): Promise<void> {
    const tab = this.active;
    const api = this.deps.api;
    if (!tab || tab.view.pageCount === 0 || this.scrubOpen || tab.signedHere) return;
    if (!api.scrubSurvey || !api.scrubApply) return;
    this.scrubOpen = true;
    this.syncSaveButtons();
    try {
      if (!(await this.settleBeforePages(tab.doc))) return;
      let survey;
      try {
        survey = await api.scrubSurvey(tab.doc);
      } catch (e) {
        const text = describeError(toAppError(e), tab.name);
        await showNotice(this.noticeLayer, {
          title: "Hidden data could not be counted",
          detail: `${text.title}. ${text.detail}`,
          buttons: [{ id: "ok", label: "OK", primary: true }],
        });
        return;
      }
      const places = await askScrub({ layer: this.noticeLayer, name: tab.name, survey });
      if (!places) return;
      let report;
      try {
        report = await api.scrubApply(tab.doc, places);
      } catch (e) {
        const text = describeError(toAppError(e), tab.name);
        await showNotice(this.noticeLayer, {
          title: text.title,
          detail: text.detail,
          buttons: [{ id: "ok", label: "OK", primary: true }],
        });
        return;
      }
      // The engine loaded the document anew: a step back would bring the data back.
      tab.history.reset();
      tab.history.markUnsaved();
      tab.scrubbed = true;
      this.syncScrubLine();
      this.applyPages(tab.doc, tab.sidebarDoc.pages);
      this.announce(scrubSummary(report));
      await showNotice(this.noticeLayer, {
        title: "Hidden data removed",
        detail: scrubSummary(report),
        buttons: [{ id: "ok", label: "OK", primary: true }],
      });
    } finally {
      this.scrubOpen = false;
      this.syncSaveButtons();
    }
  }

  private signOpen = false;

  /**
   * Signs the document in front with a certificate file. A document with changes that were not saved
   * is saved first (what is signed is a file the person has). The signed copy is a new file, which is
   * opened in a tab of its own; it is shown as it was written, with editing off.
   */
  async signWithCertificate(): Promise<void> {
    const tab = this.active;
    const api = this.deps.api;
    if (!tab || tab.view.pageCount === 0 || this.signOpen) return;
    if (!api.signPickCertificate || !api.signLoadCertificate || !api.signDocument || !api.signListFields) return;
    if (!api.signForgetCertificate || !api.signSetImageMark) return;
    this.signOpen = true;
    this.syncSaveButtons();
    try {
      // A page tool that is still changing the document would be signed in a state of no one's
      // making. A change that ends in a moment is waited for; for a long one the person is told.
      if (this.pageOps?.busyOn(tab.doc) && !(await this.changeEnded(tab.doc))) {
        if (this.pageOps.busyOn(tab.doc)) {
          const copying = this.pageOps.copyingOn(tab.doc);
          await showNotice(this.noticeLayer, {
            title: copying ? `Pages are being copied out of "${tab.name}"` : `"${tab.name}" is being changed`,
            detail: copying
              ? "The document cannot be signed while its pages are being copied out. Sign again when the copy has finished."
              : "A change to its pages is under way, and the signature would not be of the document as it will be. Sign again when the change has finished.",
            buttons: [{ id: "ok", label: "OK", primary: true }],
          });
          return;
        }
      }
      if (this.isDirty(tab)) {
        const answer = await showNotice(this.noticeLayer, {
          title: CERT_WORDS.unsavedTitle,
          detail: CERT_WORDS.unsavedDetail(tab.name),
          buttons: [
            { id: "cancel", label: CERT_WORDS.cancel, safe: true },
            { id: "save", label: CERT_WORDS.unsavedSave, primary: true },
          ],
        });
        if (answer.button !== "save") return;
        if (!(await this.saveTab(tab, false)) || this.isDirty(tab)) return;
      }
      const sizes = Array.from({ length: tab.view.pageCount }, (_, i) => tab.view.pageSizeOf(i));
      const certApi = api as CertSignApi & { render(doc: number, page: number, width: number, height: number): Promise<ArrayBuffer> };
      const signed = await askCertificateSignature({
        layer: this.noticeLayer,
        api: certApi,
        doc: tab.doc,
        fileName: tab.name,
        pages: sizes,
        page: tab.view.currentPageIndex,
        pickPicture: async () => {
          const answer = await askSignaturePicture({ layer: this.noticeLayer, tools: this.pictureTools() });
          return answer?.picture ?? null;
        },
      });
      if (signed) await this.openSigned(signed);
    } finally {
      this.signOpen = false;
      this.syncSaveButtons();
    }
  }

  /** Opens the signed copy as a tab of its own, with editing off, and says what was done. */
  private async openSigned(signed: SignedFile): Promise<void> {
    await this.openPath(signed.path);
    const tab = this.tabs.find((t) => t.path === signed.path);
    if (tab) {
      tab.signedHere = true;
      tab.view.holdEdits(true);
      tab.annotator?.setHeld(true);
      if (this.active === tab) this.syncAnnotBar();
    }
    await showNotice(this.noticeLayer, {
      title: CERT_WORDS.doneTitle,
      detail: `${CERT_WORDS.done(signed.name)} ${tab ? CERT_WORDS.doneOpened : ""} ${CERT_WORDS.readOnly}`.replace(/\s+/g, " ").trim(),
      buttons: [{ id: "ok", label: "OK", primary: true }],
    });
  }

  private setControlsEnabled(on: boolean): void {
    for (const el of [this.pageInput, this.zoomSelect, this.zoomIn, this.zoomOut]) el.disabled = !on;
    byId<HTMLButtonElement>(this.root, "print-button").disabled = !on;
  }

  private showCurrentPage(page?: number): void {
    const active = this.active;
    if (!active) return;
    // Do not overwrite what the user is typing in the box.
    if (page === undefined || this.root.activeElement !== this.pageInput) {
      this.pageInput.value = String(
        (page ?? active.view.currentPageIndex) + (active.view.pageCount === 0 ? 0 : 1),
      );
    }
  }

  private onPageInputKey(e: KeyboardEvent): void {
    const view = this.active?.view;
    if (!view) return;
    if (e.key === "Enter") {
      e.preventDefault();
      const index = parsePageInput(this.pageInput.value, view.pageCount);
      if (index !== null) view.goToPage(index);
      view.element.focus();
      this.showCurrentPage();
    } else if (e.key === "Escape") {
      e.preventDefault();
      view.element.focus();
      this.showCurrentPage();
    }
  }

  private buildZoomOptions(extra: number | null): void {
    this.zoomSelect.replaceChildren();
    const add = (value: string, label: string) => {
      const option = this.root.createElement("option");
      option.value = value;
      option.textContent = label;
      this.zoomSelect.append(option);
    };
    add("fit", "Fit width");
    const choices = [...ZOOM_CHOICES];
    if (extra !== null && !choices.some((c) => Math.abs(c - extra) < 0.005)) {
      choices.push(extra);
      choices.sort((a, b) => a - b);
    }
    for (const zoom of choices) add(String(zoom), zoomLabel(zoom));
  }

  private showZoom(zoom: number, mode: ZoomMode): void {
    if (mode.kind === "fit-width") {
      this.buildZoomOptions(null);
      this.zoomSelect.value = "fit";
      // The label of the fit option tells the actual percentage.
      this.zoomSelect.options[0].textContent = `Fit width (${zoomLabel(zoom)})`;
      return;
    }
    this.buildZoomOptions(zoom);
    const match = [...this.zoomSelect.options].find(
      (o) => o.value !== "fit" && Math.abs(Number(o.value) - zoom) < 0.005,
    );
    this.zoomSelect.value = match ? match.value : "fit";
  }

  private onZoomSelect(): void {
    const view = this.active?.view;
    if (!view) return;
    const value = this.zoomSelect.value;
    if (value === "fit") view.setFitWidth();
    else view.setZoom(Number(value));
    view.element.focus();
  }

  // ---- keyboard --------------------------------------------------------------

  private onKeyDown(e: KeyboardEvent): void {
    if (this.noticeLayer.childElementCount === 0 && this.annotationKey(e)) {
      e.preventDefault();
      return;
    }
    if (
      e.key === "Escape" &&
      this.noticeLayer.childElementCount === 0 &&
      this.designer?.open &&
      !(e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement || e.target instanceof HTMLTextAreaElement) &&
      this.designer.handleEscape()
    ) {
      e.preventDefault();
      return;
    }
    if (e.key === "Escape" && this.noticeLayer.childElementCount === 0) {
      const view = this.active?.view;
      if (view?.hasSelection && !(e.target instanceof HTMLInputElement)) {
        e.preventDefault();
        view.clearSelection();
        return;
      }
    }
    const action = actionForKey(e);
    if (!action) return;
    const target = e.target as HTMLElement | null;
    const typing =
      target instanceof HTMLInputElement ||
      target instanceof HTMLSelectElement ||
      target instanceof HTMLTextAreaElement;
    // Plain keys belong to a field or button while one has the focus; shortcuts with Ctrl always work.
    const isShortcut = e.ctrlKey || e.metaKey;
    // F3 steps through the matches also while the find box has the focus.
    const stepsMatches = action.type === "find-next" || action.type === "find-previous";
    if (!isShortcut && !stepsMatches && (typing || target instanceof HTMLButtonElement)) return;
    if (this.noticeLayer.childElementCount > 0) return;

    if (action.type === "open-file") {
      e.preventDefault();
      void this.openDialog();
    } else if (action.type === "focus-page-box") {
      e.preventDefault();
      if (!this.pageInput.disabled) {
        this.pageInput.focus();
        this.pageInput.select();
      }
    } else if (action.type === "print") {
      e.preventDefault();
      void this.printActive();
    } else if (action.type === "find") {
      e.preventDefault();
      this.find.open();
    } else if (action.type === "find-next" || action.type === "find-previous") {
      e.preventDefault();
      this.find.step(action.type === "find-next" ? 1 : -1);
    } else if (action.type === "select-all") {
      // In a text box, Ctrl+A belongs to the box.
      if (typing) return;
      e.preventDefault();
      this.active?.view.selectAll();
    } else if (action.type === "toggle-sidebar") {
      e.preventDefault();
      this.sidebar.setOpen(!this.sidebar.isOpen);
    } else if (action.type === "close-tab") {
      e.preventDefault();
      if (this.activeId !== null) void this.requestClose(this.activeId);
    } else if (action.type === "save") {
      e.preventDefault();
      void this.saveFromUser(false);
    } else if (action.type === "save-as") {
      e.preventDefault();
      void this.saveFromUser(true);
    } else if (action.type === "undo" || action.type === "redo") {
      // In a text box, undo and redo belong to the box. A drop-down list has no undo of its own,
      // and the focus stays in it after a choice.
      if (typing && !(target instanceof HTMLSelectElement)) return;
      e.preventDefault();
      void (action.type === "undo" ? this.undoActive() : this.redoActive());
    } else if (action.type === "tool") {
      e.preventDefault();
      this.chooseTool(action.tool);
    } else if (action.type === "toggle-annotations") {
      e.preventDefault();
      if (this.active?.annotator) this.setAnnotating(!this.annotOpen, !this.annotOpen);
    } else if (action.type === "next-tab" || action.type === "previous-tab") {
      e.preventDefault();
      this.stepTab(action.type === "next-tab" ? 1 : -1);
    } else if (this.active?.view.handleAction(action)) {
      e.preventDefault();
    }
  }

  /**
   * Keys for the annotation that is picked (Delete, Enter, the arrows) and for the tool in use
   * (Escape, and Enter for the note and the stamp). They belong to the annotation only when no text
   * is being typed and no button but an annotation has the focus.
   */
  private annotationKey(e: KeyboardEvent): boolean {
    const annotator = this.active?.annotator;
    if (!annotator || e.ctrlKey || e.metaKey || e.altKey) return false;
    // With the bar closed the keys belong to the page: the arrows scroll it, and nothing is picked.
    if (!this.annotOpen) return false;
    const target = e.target as HTMLElement | null;
    const typing =
      target instanceof HTMLInputElement ||
      target instanceof HTMLSelectElement ||
      target instanceof HTMLTextAreaElement;
    if (typing) return false;
    const onBox = target instanceof Element && target.closest(".annot") !== null;
    if (e.key === "Escape") return annotator.handleKey(e);
    if (target instanceof HTMLButtonElement && !onBox) return false;
    return annotator.handleKey(e);
  }

  // ---- printing --------------------------------------------------------------

  /** Asks which pages, prepares them, and opens the print dialog of the system. */
  async printActive(): Promise<void> {
    // A page tool that is still changing this document would have the print run on the old list of
    // pages. A change that ends in a moment is waited for; for a long one the user is told.
    const working = this.active;
    if (working && this.pageOps?.busyOn(working.doc) && !(await this.changeEnded(working.doc))) {
      if (this.pageOps.busyOn(working.doc)) {
        const copying = this.pageOps.copyingOn(working.doc);
        await showNotice(this.noticeLayer, {
          title: copying ? `Pages are being copied out of "${working.name}"` : `"${working.name}" is being changed`,
          detail: copying
            ? "The document cannot be printed while its pages are being copied out. Print again when the copy has finished."
            : "A change to its pages is under way, and the print would show the pages as they were. Print again when the change has finished.",
          buttons: [{ id: "ok", label: "OK", primary: true }],
        });
        return;
      }
    }
    const tab = this.active;
    if (!tab || this.printing || tab.view.pageCount === 0) return;
    this.printing = true;
    try {
      // The pages are drawn from the document, so what was typed must be in it. The flush can end
      // the tab (a lost engine); then there is nothing to print.
      if (tab.view.hasPendingFormInput) await this.flushForms([tab]);
      if (!this.tabs.includes(tab)) return;
      const choice = await showPrintDialog(this.noticeLayer, {
        name: tab.name,
        pageCount: tab.view.pageCount,
        currentPage: tab.view.currentPageIndex,
      });
      if (!choice || choice.pages.length === 0) return;
      const job = (this.printJob ??= new PrintJob(this.printRoot, {
        render: (doc, page, width, height) => this.api.render(doc, page, width, height),
        encode: this.deps.print?.encode ?? encodeJpeg,
        createUrl: this.deps.print?.createUrl ?? ((blob) => URL.createObjectURL(blob)),
        revokeUrl: this.deps.print?.revokeUrl ?? ((url) => URL.revokeObjectURL(url)),
        print:
          this.deps.print?.print ??
          (() => {
            this.root.defaultView?.print();
            return Promise.resolve();
          }),
      }));
      const progress = showPrintProgress(this.noticeLayer, () => job.cancel());
      try {
        await job.run(tab.doc, tab.sidebarDoc.pages, choice.pages, (p) => progress.update(p));
      } finally {
        progress.close();
      }
    } catch (e) {
      const text = describeError(toAppError(e), tab.name);
      await showNotice(this.noticeLayer, {
        title: "The document could not be printed",
        detail:
          text.title === "Something went wrong"
            ? `${text.detail} Nothing was sent to the printer.`
            : `${text.title}. Nothing was sent to the printer.`,
        buttons: [{ id: "ok", label: "OK", primary: true }],
      });
    } finally {
      this.printing = false;
    }
  }

  // ---- copying, and links ----------------------------------------------------

  /**
   * Keeps the selected text in a hidden element that is really selected, so that the Copy of the
   * system (the menu, the keyboard, a context menu) has something to copy and is not greyed out.
   * A very long selection is not put in the page; Copy then uses the loaded text directly.
   */
  private updateSelectionProxy(tab: Tab): void {
    if (this.active !== tab) return;
    const { text, missing } = tab.view.selectedText();
    if (missing.length > 0 || text.length === 0) {
      this.selectionProxy.textContent = "";
      return;
    }
    this.selectionProxy.textContent = text.length <= 200_000 ? text : " ";
    const selection = this.root.getSelection?.() ?? null;
    selection?.removeAllRanges();
    const range = this.root.createRange();
    range.selectNodeContents(this.selectionProxy);
    selection?.addRange(range);
  }

  private onCopy(e: ClipboardEvent): void {
    const target = e.target;
    // A text box copies its own text.
    if (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement) return;
    const view = this.active?.view;
    if (!view?.hasSelection) return;
    const { text, missing, cut } = view.selectedText();
    // A selection with no text in it (a scanned page) leaves the clipboard as it was.
    if (missing.length === 0 && text.length === 0) return;
    if (missing.length === 0 && e.clipboardData) {
      e.clipboardData.setData("text/plain", text);
      e.preventDefault();
      // Everything is loaded, but the engine may have cut a page: the reader is told here too.
      if (cut > 0) void this.tellAboutCopy({ pages: 0, total: 0, failed: [], truncated: false, cut });
      return;
    }
    // Some pages are not loaded yet: fetch them, then write the text to the clipboard.
    e.preventDefault();
    void this.copyFetched(view);
  }

  /**
   * Copies a selection that has pages not loaded yet. The text is written after the copy event is
   * over, which some web views allow only after a press of a key: that can fail. Whatever goes
   * wrong, or is left out, the reader is told, so a copy is never taken for the whole text when it
   * is not. A copy that is already running for the document, a document that was closed on the
   * way and a selection that was changed on the way write nothing.
   */
  private async copyFetched(view: DocumentView): Promise<void> {
    let shown = -1;
    const copy = await view.loadSelectedText((done, total) => {
      // The line is updated in steps of 5 percent, so a screen reader is not told every page.
      const step = Math.floor((done * 20) / total);
      if (step === shown) return;
      shown = step;
      this.copyLines.set(view, `Copying the text: page ${done} of ${total}`);
      this.showCopyLine();
    });
    // A press that found a copy already running did not start a line, so it leaves the line alone.
    if (copy.status !== "busy") {
      this.copyLines.delete(view);
      this.showCopyLine();
    }
    if (copy.status === "changed") {
      await showNotice(this.noticeLayer, {
        title: "The text was not copied",
        detail: "The selection changed while the text was being copied, so nothing was put on the clipboard. Select the text again and press Copy.",
        buttons: [{ id: "ok", label: "OK", primary: true }],
      });
      return;
    }
    if (copy.status !== "done") return;
    if (copy.text.length > 0) {
      try {
        const clipboard = this.root.defaultView?.navigator.clipboard;
        if (!clipboard) throw new Error("no clipboard");
        await clipboard.writeText(copy.text);
      } catch {
        await showNotice(this.noticeLayer, {
          title: "The text could not be copied",
          detail:
            "Patient Partridge could not put the text on the clipboard. Select it again and press Copy, or select less text.",
          buttons: [{ id: "ok", label: "OK", primary: true }],
        });
        return;
      }
    } else if (copy.failed.length === 0 && !copy.truncated) {
      return;
    }
    await this.tellAboutCopy(copy, copy.text.length === 0);
  }

  /** Shows the line of the copy that started last and is still running, or hides the line. */
  private showCopyLine(): void {
    const last = [...this.copyLines.values()].at(-1);
    this.copyStatus.textContent = last ?? "";
    this.copyStatus.hidden = last === undefined;
  }

  /** Says what a copy left out, if anything. */
  private async tellAboutCopy(
    copy: Pick<CopyResult, "pages" | "total" | "failed" | "truncated" | "cut">,
    nothing = false,
  ): Promise<void> {
    const left: string[] = [];
    if (copy.truncated) {
      left.push(
        `The text of ${copy.pages} of ${copy.total} pages was copied. One copy holds a limited amount of text, so the rest is missing. Select a smaller part to copy the rest.`,
      );
    }
    if (copy.failed.length > 0) {
      const n = copy.failed.length;
      left.push(`${n === 1 ? "1 page" : `${n} pages`} could not be read, so the text is missing there.`);
    }
    if (copy.cut > 0) {
      left.push(
        `${copy.cut === 1 ? "1 page has" : `${copy.cut} pages have`} more text than the reader can handle, so the end of the text on ${copy.cut === 1 ? "it is" : "them is"} missing.`,
      );
    }
    if (left.length === 0) return;
    await showNotice(this.noticeLayer, {
      title: nothing ? "The text could not be copied" : "Only part of the text was copied",
      detail: left.join(" "),
      buttons: [{ id: "ok", label: "OK", primary: true }],
    });
  }

  // ---- the menu of the right mouse button -----------------------------------------

  /**
   * The web view's own context menu is off in the finished app (it holds Reload), and it would
   * not copy the text of a page anyway: the text is drawn by the app. So the right mouse button on
   * selected text opens a small menu of the app's own with Copy. Text boxes keep the menu of the
   * web view, which has Cut, Copy and Paste.
   */
  private initContextMenu(): void {
    const menu = byId(this.root, "context-menu");
    const copy = byId<HTMLButtonElement>(this.root, "context-copy");
    const close = () => {
      menu.hidden = true;
    };
    this.root.addEventListener("contextmenu", (e) => {
      const target = e.target;
      if (target instanceof Element && target.closest("input, textarea, select")) return;
      close();
      const view = this.active?.view;
      if (!view?.hasSelection || !(target instanceof Node) || !view.element.contains(target)) return;
      e.preventDefault();
      menu.style.left = `${Math.max(0, Math.min(e.clientX, (this.root.defaultView?.innerWidth ?? 0) - 140))}px`;
      menu.style.top = `${Math.max(0, Math.min(e.clientY, (this.root.defaultView?.innerHeight ?? 0) - 56))}px`;
      menu.hidden = false;
      copy.focus({ preventScroll: true });
    });
    copy.addEventListener("click", () => {
      close();
      const view = this.active?.view;
      if (view?.hasSelection) void this.copySelection(view);
      view?.element.focus({ preventScroll: true });
    });
    menu.addEventListener("keydown", (e) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        close();
        this.active?.view.element.focus({ preventScroll: true });
      }
    });
    this.root.addEventListener("pointerdown", (e) => {
      if (!menu.hidden && e.target instanceof Node && !menu.contains(e.target)) close();
    });
    this.root.addEventListener("scroll", close, true);
  }

  /** Copy from the menu: the same as Ctrl+C, except that the text is written here, on a press. */
  private async copySelection(view: DocumentView): Promise<void> {
    const { text, missing, cut } = view.selectedText();
    if (missing.length > 0) {
      await this.copyFetched(view);
      return;
    }
    // Nothing to copy (a scanned page): the clipboard keeps what it had.
    if (text.length === 0) return;
    try {
      const clipboard = this.root.defaultView?.navigator.clipboard;
      if (!clipboard) throw new Error("no clipboard");
      await clipboard.writeText(text);
    } catch {
      await showNotice(this.noticeLayer, {
        title: "The text could not be copied",
        detail: "Patient Partridge could not put the text on the clipboard. Press Ctrl+C instead.",
        buttons: [{ id: "ok", label: "OK", primary: true }],
      });
      return;
    }
    if (cut > 0) await this.tellAboutCopy({ pages: 0, total: 0, failed: [], truncated: false, cut });
  }

  /** A link on a page was pressed. A page link just goes there; a web address is asked about first. */
  private async onLink(tab: Tab, link: PageLinkInfo, _page: number): Promise<void> {
    if (link.page !== null) {
      tab.view.goToPage(link.page);
      return;
    }
    const uri = link.uri ?? "";
    const verdict = classifyUri(uri);
    if (verdict.kind === "blocked") {
      await showNotice(this.noticeLayer, {
        title: "This link is not opened",
        detail: verdict.reason,
        quote: visibleAddress(uri.length > 300 ? `${uri.slice(0, 300)}…` : uri),
        buttons: [{ id: "ok", label: "OK", primary: true }],
      });
      return;
    }
    const answer = await showNotice(this.noticeLayer, {
      title: "Open this link in your browser?",
      detail: `This document wants to open a web address on the site ${verdict.host}. Only open it if you trust the document.`,
      quote: verdict.url,
      armMs: this.deps.linkAnswerDelayMs ?? LINK_ANSWER_DELAY_MS,
      buttons: [
        { id: "cancel", label: "Cancel", safe: true },
        { id: "open", label: "Open in browser", primary: true },
      ],
    });
    if (answer.button !== "open") return;
    try {
      await this.deps.api.openLink(tab.doc, uri);
    } catch {
      await showNotice(this.noticeLayer, {
        title: "The link could not be opened",
        detail: "Patient Partridge could not start your web browser. Copy the address from the document instead.",
        buttons: [{ id: "ok", label: "OK", primary: true }],
      });
    }
  }

  private stepTab(direction: 1 | -1): void {
    if (this.tabs.length < 2) return;
    const index = this.tabs.findIndex((t) => t.id === this.activeId);
    const next = this.tabs[(index + direction + this.tabs.length) % this.tabs.length];
    this.activate(next.id);
  }
}
