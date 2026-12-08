// The box for turning pages into images: the resolution (100, 150 or 300 dpi) and colour or shades
// of grey. Each page becomes an image of itself as it is shown, and nothing else stays on it: its
// text cannot be selected, copied or searched, its links, comments and form fields go, and what a
// hidden layer drew on it goes with them. It cannot be taken back with Undo.

import { FLATTEN_DEFAULT_DPI, FLATTEN_DPIS, type FlattenResult } from "../lib/pagesapi";
import { pagesWord } from "../lib/pages";

export interface FlattenRequest {
  /** The layer of the message boxes. */
  layer: HTMLElement;
  name: string;
  /** How many pages are to be turned into images. */
  count: number;
}

export interface FlattenChoice {
  dpi: number;
  gray: boolean;
}

/** What turning pages into images means, in words for the box. */
export const FLATTEN_NOTE =
  "Each page becomes an image of itself as it is shown, and nothing else stays on it: its text can no longer be selected, copied or searched, and its links, comments and form fields go, and so does what only these pages used (fonts, images). When the document has tags (a structure tree), the tags go too: they may describe these pages. Document properties, XMP metadata and bookmark titles stay: they belong to the whole document; remove them with Remove hidden data. This cannot be taken back with Undo.";

/** What every save does from then on, in words for the line under the toolbar. */
export const FLATTEN_STAYS_ACTIVE =
  "Until the document is closed, every save also removes thumbnails, private data of other programs, attached files, scripts, multimedia and earlier versions of the file, and is checked before it is written.";

/** Shows the box. Resolves with the choice, or null when cancelled. */
export function askFlatten(request: FlattenRequest): Promise<FlattenChoice | null> {
  return new Promise((resolve) => {
    const previousFocus = document.activeElement as HTMLElement | null;
    const form = document.createElement("form");
    form.className = "sheet notice flatten-sheet";
    form.noValidate = true;
    form.setAttribute("role", "dialog");
    form.setAttribute("aria-modal", "true");
    form.setAttribute("aria-labelledby", "flatten-title");
    form.setAttribute("aria-describedby", "flatten-note");

    const title = document.createElement("h2");
    title.className = "sheet-title";
    title.id = "flatten-title";
    title.textContent = `Turn ${pagesWord(request.count)} into images`;
    const note = document.createElement("p");
    note.className = "sheet-text";
    note.id = "flatten-note";
    note.textContent = `${FLATTEN_NOTE} The pages are of ${request.name}.`;

    const group = (legendText: string, name: string, options: [string, string, boolean][]) => {
      const set = document.createElement("fieldset");
      set.className = "flatten-options";
      const legend = document.createElement("legend");
      legend.textContent = legendText;
      set.append(legend);
      for (const [value, words, checked] of options) {
        const label = document.createElement("label");
        const input = document.createElement("input");
        input.type = "radio";
        input.name = name;
        input.value = value;
        input.checked = checked;
        const text = document.createElement("span");
        text.textContent = words;
        label.append(input, text);
        set.append(label);
      }
      return set;
    };
    const dpiWords: Record<number, string> = {
      100: "100 dpi (smaller file)",
      150: "150 dpi",
      300: "300 dpi (sharper, larger file)",
    };
    const resolution = group(
      "Resolution",
      "flatten-dpi",
      FLATTEN_DPIS.map((d) => [String(d), dpiWords[d], d === FLATTEN_DEFAULT_DPI]),
    );
    const colour = group("Colour", "flatten-colour", [
      ["colour", "Colour", true],
      ["gray", "Shades of grey", false],
    ]);

    const foot = document.createElement("div");
    foot.className = "sheet-foot";
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.className = "btn btn-secondary";
    cancel.textContent = "Cancel";
    const go = document.createElement("button");
    go.type = "submit";
    go.className = "btn btn-primary";
    go.textContent = "Turn into images";
    foot.append(cancel, go);
    form.append(title, note, resolution, colour, foot);

    const focusable = () => [...form.querySelectorAll<HTMLElement>("input, button")];
    const finish = (answer: FlattenChoice | null) => {
      form.remove();
      request.layer.hidden = request.layer.childElementCount === 0;
      request.layer.removeEventListener("keydown", onKey);
      previousFocus?.focus?.();
      resolve(answer);
    };
    const onKey = (e: KeyboardEvent) => {
      if (request.layer.lastElementChild !== form) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        finish(null);
      } else if (e.key === "Tab") {
        const all = focusable();
        const first = all[0];
        const last = all[all.length - 1];
        if (e.shiftKey && document.activeElement === first) {
          e.preventDefault();
          last?.focus();
        } else if (!e.shiftKey && document.activeElement === last) {
          e.preventDefault();
          first?.focus();
        }
      }
    };
    request.layer.addEventListener("keydown", onKey);
    cancel.addEventListener("click", () => finish(null));
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      const picked = (name: string) => form.querySelector<HTMLInputElement>(`input[name="${name}"]:checked`)?.value;
      finish({
        dpi: Number(picked("flatten-dpi") ?? FLATTEN_DEFAULT_DPI),
        gray: picked("flatten-colour") === "gray",
      });
    });

    request.layer.append(form);
    request.layer.hidden = false;
    form.querySelector<HTMLInputElement>('input[name="flatten-dpi"]:checked')?.focus();
  });
}

/**
 * What turning pages into images removed, in one sentence for the line under the toolbar. `pages`
 * are counted from 0; null for a flat copy of every page.
 */
export function flattenLine(r: FlattenResult, pages: number[] | null): string {
  const which =
    pages === null
      ? "Every page was turned into an image"
      : pages.length === 1
        ? `Page ${pages[0] + 1} was turned into an image`
        : `Pages ${pages.map((p) => p + 1).join(", ")} were turned into images`;
  const gone = ["text", "drawings", "images", "comments", "links", "form fields"];
  return `${which}: ${pages !== null && pages.length === 1 ? "its" : "their"} ${gone.slice(0, -1).join(", ")} and ${gone[gone.length - 1]} were removed${r.structure ? ", with the tags of the document (the structure tree)" : ""}.`;
}

/** What turning pages into images did, in a few sentences for a message. */
export function flattenSummary(r: FlattenResult): string {
  const parts = [`${pagesWord(r.pages)} turned into images.`];
  const gone: string[] = [];
  if (r.links > 0) gone.push(r.links === 1 ? "1 link" : `${r.links} links`);
  if (r.annotations > 0) gone.push(r.annotations === 1 ? "1 comment" : `${r.annotations} comments`);
  if (r.fields > 0) gone.push(r.fields === 1 ? "1 form field" : `${r.fields} form fields`);
  if (gone.length > 0) parts.push(`Gone with them: ${gone.join(", ")}.`);
  if (r.textPages > 0) {
    parts.push(
      r.textPages === 1
        ? "The text of 1 page can no longer be selected, copied or searched."
        : `The text of ${r.textPages} pages can no longer be selected, copied or searched.`,
    );
  }
  if (r.structure) {
    parts.push("The tags of the document (the structure tree) were removed as well: they may have described these pages.");
  }
  if (r.lowered > 0) {
    parts.push(
      `${pagesWord(r.lowered)} ${r.lowered === 1 ? "was" : "were"} too big for the resolution asked and ${r.lowered === 1 ? "was" : "were"} drawn at ${r.lowestDpi} dpi or more.`,
    );
  }
  return parts.join(" ");
}

/**
 * The name of the tab of a flat copy of the document `name` (a file name): a new document with no
 * file of its own until it is saved under a name.
 */
export function flatCopyName(name: string): string {
  return `${name.replace(/\.pdf$/i, "")} (flat copy)`;
}
