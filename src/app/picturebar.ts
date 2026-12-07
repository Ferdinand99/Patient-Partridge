// The bar of the picture tools: replace and delete the picked picture, undo and redo, and the line
// that says what deleting does not do. It holds no state of its own: `render` shows the state it is
// given, and a press goes to the handlers. It works with the keyboard like any toolbar: one stop in
// the Tab order, the arrow keys move along the buttons, Home and End go to the ends.

export interface PictureBarHandlers {
  toggle(open: boolean): void;
  replace(): void;
  remove(): void;
  undo(): void;
  redo(): void;
}

export interface PictureBarState {
  /** The app process has the picture tools, so the button shows. */
  available: boolean;
  open: boolean;
  /** There is a document the tools can work on. */
  enabled: boolean;
  canReplace: boolean;
  canRemove: boolean;
  canUndo: boolean;
  canRedo: boolean;
  undoLabel: string | null;
  redoLabel: string | null;
  /** A line about the page or the pick, or null. */
  note: string | null;
}

function byId<T extends HTMLElement>(root: Document, id: string): T {
  const el = root.getElementById(id);
  if (!el) throw new Error(`missing element #${id}`);
  return el as T;
}

export class PictureBar {
  private readonly bar: HTMLElement;
  private readonly toggle: HTMLButtonElement;
  private readonly noteLine: HTMLElement;
  private readonly replaceButton: HTMLButtonElement;
  private readonly deleteButton: HTMLButtonElement;
  private readonly undoButton: HTMLButtonElement;
  private readonly redoButton: HTMLButtonElement;
  private stop: HTMLButtonElement | null = null;

  constructor(
    root: Document,
    private readonly handlers: PictureBarHandlers,
  ) {
    this.bar = byId(root, "picturebar");
    this.toggle = byId(root, "pictures-button");
    this.noteLine = byId(root, "picture-note");
    this.replaceButton = byId(root, "picture-replace");
    this.deleteButton = byId(root, "picture-delete");
    this.undoButton = byId(root, "picture-undo");
    this.redoButton = byId(root, "picture-redo");
    this.replaceButton.addEventListener("click", () => this.handlers.replace());
    this.deleteButton.addEventListener("click", () => this.handlers.remove());
    this.undoButton.addEventListener("click", () => this.handlers.undo());
    this.redoButton.addEventListener("click", () => this.handlers.redo());
    this.toggle.addEventListener("click", () => this.handlers.toggle(Boolean(this.bar.hidden)));
    this.bar.addEventListener("keydown", (e) => this.onKey(e));
    this.bar.addEventListener("focusin", (e) => {
      if (e.target instanceof HTMLButtonElement && this.buttons().includes(e.target)) this.setStop(e.target);
    });
  }

  private buttons(): HTMLButtonElement[] {
    return [...this.bar.querySelectorAll<HTMLButtonElement>("button")].filter(
      (b) => !b.disabled && !b.hidden && b.closest("[hidden]") === null,
    );
  }

  private setStop(button: HTMLButtonElement | null): void {
    this.stop = button;
    for (const b of this.bar.querySelectorAll<HTMLButtonElement>("button")) b.tabIndex = b === button ? 0 : -1;
  }

  private onKey(e: KeyboardEvent): void {
    const keys = ["ArrowLeft", "ArrowRight", "Home", "End"];
    if (!keys.includes(e.key) || e.ctrlKey || e.metaKey || e.altKey) return;
    const list = this.buttons();
    if (list.length === 0) return;
    const at = list.indexOf(document.activeElement as HTMLButtonElement);
    const next =
      e.key === "Home" ? 0 : e.key === "End" ? list.length - 1 : (at + (e.key === "ArrowRight" ? 1 : -1) + list.length) % list.length;
    e.preventDefault();
    e.stopPropagation();
    list[next].focus();
  }

  render(state: PictureBarState): void {
    this.bar.hidden = !state.available || !state.open || !state.enabled;
    this.toggle.hidden = !state.available;
    this.toggle.disabled = !state.enabled;
    this.toggle.setAttribute("aria-pressed", String(state.open && state.enabled));
    this.noteLine.textContent = state.note ?? "";
    this.replaceButton.disabled = !state.canReplace;
    this.deleteButton.disabled = !state.canRemove;
    this.undoButton.disabled = !state.canUndo;
    this.redoButton.disabled = !state.canRedo;
    this.undoButton.title = state.undoLabel ? `Undo ${state.undoLabel.toLowerCase()} (Ctrl+Z)` : "Undo (Ctrl+Z)";
    this.undoButton.setAttribute("aria-label", state.undoLabel ? `Undo ${state.undoLabel.toLowerCase()}` : "Undo");
    this.redoButton.title = state.redoLabel ? `Redo ${state.redoLabel.toLowerCase()} (Ctrl+Y)` : "Redo (Ctrl+Y)";
    this.redoButton.setAttribute("aria-label", state.redoLabel ? `Redo ${state.redoLabel.toLowerCase()}` : "Redo");
    const stop = this.stop && this.buttons().includes(this.stop) ? this.stop : null;
    this.setStop(stop ?? this.buttons()[0] ?? null);
  }

  focusBar(): void {
    (this.stop && !this.stop.disabled ? this.stop : this.buttons()[0])?.focus();
  }
}
