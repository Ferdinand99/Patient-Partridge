// The box for removing hidden data ("Fjern skjulte data"): one tick per kind of data that a PDF
// keeps beside its pages, with how many of each the document holds. Some kinds are always
// removed (a file that keeps them could not be checked before it is saved); the person chooses
// the rest. Hidden layers are never removed this way (that would show them); the box names the
// pages that draw in one, so that the person can make those pages flat.

/** What the document holds of one kind, as the app reports it. */
export interface ScrubPlace {
  place: string;
  count: number;
}

/** A survey of the document (the app's `scrub_survey`), pages counted from 1. */
export interface ScrubSurvey {
  counts: ScrubPlace[];
  /** The kinds every removal takes out. */
  required: string[];
  /** The kinds ticked to begin with. */
  defaults: string[];
  hiddenLayers: number;
  hiddenPagesTotal: number;
  hiddenPages: number[];
}

export interface ScrubRequest {
  /** The layer of the message boxes. */
  layer: HTMLElement;
  name: string;
  survey: ScrubSurvey;
}

/** The kinds, in the order the box lists them, with their words. */
export const SCRUB_PLACES: ReadonlyArray<readonly [string, string]> = [
  ["info", "Document properties (title, author, subject, keywords)"],
  ["metadata", "XMP metadata, of the document and of its images and pages"],
  ["outlines", "Bookmarks"],
  ["structure", "Tags and structure (the reading order and alternative texts)"],
  ["destinations", "Named destinations (links keep where they go)"],
  ["page_labels", "Page labels"],
  ["threads", "Article threads"],
  ["thumbnails", "Page thumbnails"],
  ["piece_info", "Private data of other programs"],
  ["attachments", "Attached files"],
  ["scripts", "Scripts and actions that run by themselves"],
  ["media", "Multimedia (video, sound, 3D)"],
  ["one_revision", "Earlier versions of the file and objects nothing uses"],
  ["annot_authors", "Authors and dates of comments"],
  ["annot_contents", "Text of comments"],
  ["popups", "Pop-up notes of comments"],
  ["rich_text", "Formatted text of comments and fields"],
  ["field_values", "Values of form fields"],
  ["signatures", "Signature fields and signatures"],
  ["form", "The whole form: its fields and what they show"],
];

function countText(n: number): string {
  if (n === 0) return "none found";
  return n === 1 ? "1 found" : `${n} found`;
}

function pagesText(pages: number[], total: number): string {
  const listed = pages.slice(0, 12).join(", ");
  const more = total > Math.min(pages.length, 12) ? ` and ${total - Math.min(pages.length, 12)} more` : "";
  return `${total === 1 ? "page" : "pages"} ${listed}${more}`;
}

/** Shows the box. Resolves with the kinds to remove (the fixed ones included), or null when cancelled. */
export function askScrub(request: ScrubRequest): Promise<string[] | null> {
  return new Promise((resolve) => {
    const { survey } = request;
    const previousFocus = document.activeElement as HTMLElement | null;
    const counts = new Map(survey.counts.map((c) => [c.place, c.count]));
    const required = new Set(survey.required);
    const defaults = new Set(survey.defaults);

    const form = document.createElement("form");
    form.className = "sheet notice scrub-sheet";
    form.noValidate = true;
    form.setAttribute("role", "dialog");
    form.setAttribute("aria-modal", "true");
    form.setAttribute("aria-labelledby", "scrub-title");
    form.setAttribute("aria-describedby", "scrub-note");

    const title = document.createElement("h2");
    title.className = "sheet-title";
    title.id = "scrub-title";
    title.textContent = "Remove hidden data";
    const note = document.createElement("p");
    note.className = "sheet-text scrub-note";
    note.id = "scrub-note";
    note.textContent =
      `Removes from ${request.name} what a PDF keeps beside its pages. The pages look the same. ` +
      "The file is written again in one piece when you save it, and every save is checked first. " +
      "What is removed cannot be brought back with Undo.";

    const list = document.createElement("fieldset");
    list.className = "scrub-places";
    const legend = document.createElement("legend");
    legend.textContent = "Remove";
    list.append(legend);
    for (const [place, words] of SCRUB_PLACES) {
      const label = document.createElement("label");
      label.className = "scrub-place";
      const box = document.createElement("input");
      box.type = "checkbox";
      box.name = "scrub-place";
      box.value = place;
      const fixed = required.has(place);
      box.checked = fixed || defaults.has(place);
      box.disabled = fixed;
      const text = document.createElement("span");
      text.className = "scrub-words";
      text.textContent = words;
      const count = document.createElement("span");
      count.className = "scrub-count";
      const n = counts.get(place) ?? 0;
      count.textContent = fixed ? `${countText(n)}, always removed` : countText(n);
      if (n === 0) label.classList.add("scrub-none");
      label.append(box, text, count);
      list.append(label);
    }

    const parts: HTMLElement[] = [title, note, list];
    if (survey.hiddenLayers > 0) {
      const layers = document.createElement("p");
      layers.className = "sheet-text scrub-layers";
      layers.setAttribute("role", "note");
      const n = survey.hiddenLayers;
      layers.textContent =
        `The document has ${n} hidden ${n === 1 ? "layer" : "layers"}` +
        (survey.hiddenPagesTotal > 0 ? `, drawn on ${pagesText(survey.hiddenPages, survey.hiddenPagesTotal)}` : "") +
        ". They stay in the file: removing them this way would show them. " +
        "Make those pages flat to take what the layers hide out of the file.";
      parts.push(layers);
    }

    const foot = document.createElement("div");
    foot.className = "sheet-foot";
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.className = "btn btn-secondary";
    cancel.textContent = "Cancel";
    const go = document.createElement("button");
    go.type = "submit";
    go.className = "btn btn-primary";
    go.textContent = "Remove";
    foot.append(cancel, go);
    parts.push(foot);
    form.append(...parts);

    const finish = (answer: string[] | null) => {
      form.remove();
      request.layer.hidden = request.layer.childElementCount === 0;
      request.layer.removeEventListener("keydown", onKey);
      previousFocus?.focus?.();
      resolve(answer);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && request.layer.lastElementChild === form) {
        e.preventDefault();
        e.stopPropagation();
        finish(null);
      }
    };
    request.layer.addEventListener("keydown", onKey);
    cancel.addEventListener("click", () => finish(null));
    form.addEventListener("submit", (e) => {
      e.preventDefault();
      const chosen = [...form.querySelectorAll<HTMLInputElement>('input[name="scrub-place"]')]
        .filter((b) => b.checked)
        .map((b) => b.value);
      finish(chosen);
    });

    request.layer.append(form);
    request.layer.hidden = false;
    go.focus();
  });
}

/** What a removal took out, in a few words for a message. */
export function scrubSummary(report: ScrubSurvey): string {
  const words = new Map(SCRUB_PLACES);
  const taken = report.counts
    .filter((c) => c.count > 0 && words.has(c.place))
    .map((c) => `${(words.get(c.place) ?? c.place).split(/[,(:]/)[0].trim().toLowerCase()} (${c.count})`);
  const what = taken.length > 0 ? `Removed: ${taken.join(", ")}.` : "Nothing of the chosen kinds was found.";
  const layers =
    report.hiddenLayers > 0
      ? ` Hidden layers stay on ${pagesText(report.hiddenPages, report.hiddenPagesTotal)}; make them flat to remove them.`
      : "";
  return `${what}${layers} Save to write the file without it.`;
}
