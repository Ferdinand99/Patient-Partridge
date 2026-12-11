// The bar of redaction: the button that turns the marking on and off, the choice of taking out only
// what lies under the marks (the marked letters of text, the pixels of pictures under them), the two answers to what a preview refused (make those pages flat,
// empty a shared field everywhere), and Preview, Redact and Clear marks. A line says what the last
// preview or redaction did.

export interface RedactBarHandlers {
  toggle(open: boolean): void;
  preview(): void;
  apply(): void;
  clear(): void;
  setFlatten(on: boolean): void;
  setClearFields(on: boolean): void;
  setPartial(on: boolean): void;
  setForeign(answer: "keep" | "apply" | "remove"): void;
  markAlso(): void;
}

export interface RedactBarState {
  /** The app process can redact, so the button shows. */
  available: boolean;
  open: boolean;
  /** There is a document in front. */
  enabled: boolean;
  marks: number;
  canPreview: boolean;
  canApply: boolean;
  offersFlatten: boolean;
  offersClear: boolean;
  flatten: boolean;
  clearFields: boolean;
  /** Only what lies under the marks is taken out (the marked letters of text, the pixels of
   * pictures under them), where the engine can. */
  partial: boolean;
  /** The last preview was refused for redaction marks of another program. */
  offersForeign: boolean;
  foreign: "keep" | "apply" | "remove";
  /** The words of the offer to mark the same on other pages, or null. */
  alsoOffer: string | null;
  note: string | null;
}

function byId<T extends HTMLElement>(root: Document, id: string): T {
  const el = root.getElementById(id);
  if (!el) throw new Error(`missing element #${id}`);
  return el as T;
}

export class RedactBar {
  private readonly bar: HTMLElement;
  private readonly toggle: HTMLButtonElement;
  private readonly noteLine: HTMLElement;
  private readonly count: HTMLElement;
  private readonly previewButton: HTMLButtonElement;
  private readonly applyButton: HTMLButtonElement;
  private readonly clearButton: HTMLButtonElement;
  private readonly flatten: HTMLInputElement;
  private readonly clearFields: HTMLInputElement;
  private readonly partial: HTMLInputElement;
  private readonly foreign: HTMLSelectElement;
  private readonly alsoButton: HTMLButtonElement;
  private openNow = false;

  constructor(root: Document, handlers: RedactBarHandlers) {
    this.bar = byId(root, "redactbar");
    this.toggle = byId(root, "redact-button");
    this.noteLine = byId(root, "redact-note");
    this.count = byId(root, "redact-count");
    this.previewButton = byId(root, "redact-preview");
    this.applyButton = byId(root, "redact-apply");
    this.clearButton = byId(root, "redact-clear");
    this.flatten = byId(root, "redact-flatten");
    this.clearFields = byId(root, "redact-clear-fields");
    this.partial = byId(root, "redact-partial");
    this.foreign = byId(root, "redact-foreign");
    this.alsoButton = byId(root, "redact-also");
    this.toggle.addEventListener("click", () => handlers.toggle(!this.openNow));
    this.previewButton.addEventListener("click", () => handlers.preview());
    this.applyButton.addEventListener("click", () => handlers.apply());
    this.clearButton.addEventListener("click", () => handlers.clear());
    this.flatten.addEventListener("change", () => handlers.setFlatten(this.flatten.checked));
    this.clearFields.addEventListener("change", () => handlers.setClearFields(this.clearFields.checked));
    this.partial.addEventListener("change", () => handlers.setPartial(this.partial.checked));
    this.foreign.addEventListener("change", () => {
      const v = this.foreign.value;
      handlers.setForeign(v === "apply" || v === "remove" ? v : "keep");
    });
    this.alsoButton.addEventListener("click", () => handlers.markAlso());
  }

  render(s: RedactBarState): void {
    this.openNow = s.open;
    this.toggle.hidden = !s.available;
    this.toggle.disabled = !s.enabled;
    this.toggle.setAttribute("aria-pressed", String(s.open));
    this.bar.hidden = !s.open;
    this.count.textContent = s.marks === 1 ? "1 region marked" : `${s.marks} regions marked`;
    this.previewButton.disabled = !s.canPreview;
    this.applyButton.disabled = !s.canApply;
    this.clearButton.disabled = s.marks === 0;
    this.flatten.checked = s.flatten;
    this.flatten.closest("label")?.toggleAttribute("hidden", !(s.offersFlatten || s.flatten));
    this.clearFields.checked = s.clearFields;
    this.partial.checked = s.partial;
    this.clearFields.closest("label")?.toggleAttribute("hidden", !(s.offersClear || s.clearFields));
    this.foreign.value = s.foreign;
    this.foreign.closest("label")?.toggleAttribute("hidden", !(s.offersForeign || s.foreign !== "keep"));
    this.alsoButton.hidden = s.alsoOffer === null;
    this.alsoButton.textContent = s.alsoOffer ?? "";
    this.noteLine.textContent =
      s.note ??
      (s.partial
        ? "Drag over what to remove. Of a line of text only the marked letters are removed, of a picture only its pixels under a region; everything else a region touches is removed whole."
        : "Drag over what to remove. Everything a region touches is removed whole.");
  }

  focusBar(): void {
    this.previewButton.focus();
  }
}
