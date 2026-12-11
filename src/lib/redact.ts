// Redaction of whole objects and of the marked letters of text, as the window sees it: the regions
// the person marks, the plan the engine works out for them (what goes, what is refused, what stays
// elsewhere), and the words for each. The window never sees what is taken out (the text, the
// values): the app process keeps that for the check of every later save (src-tauri/src/redact.rs).

/** A box on the page as it is drawn: left, top, right, bottom, in points from its top left. */
export type Rect = [number, number, number, number];

/** A region the person marked: a page (from 0) and a box on it. */
export interface RedactMark {
  page: number;
  rect: Rect;
}

/** One thing a plan takes out. Pages from 1. */
export interface PlanItemView {
  page: number;
  kind: "text" | "image" | "path" | "shading" | "form" | "annotation" | "link" | "widget" | "glyphs" | "pixels" | string;
  rect: Rect;
}

export interface PlanView {
  /** The plan's number, to apply it with. */
  id: string;
  /** The plan can be applied: its result passed the check and nothing was refused. */
  applies: boolean;
  items: PlanItemView[];
  /** Pages (from 1) that the plan makes flat instead. */
  flattened: number[];
  refusals: { page: number; why: string }[];
  /** Pages (from 1) that still show some of what goes: a form or image drawn there too, the same text. */
  alsoOn: number[];
  /** Where those pages show it (as a reader sees it), to mark it there too. Pages from 1. */
  alsoMarks: PlanItemView[];
  /** The tags of the document (its structure tree) go too: they held what goes, or a page is made flat. */
  structure: boolean;
  check: {
    clean: boolean;
    findings: { place: string; kind: string | null; count: number }[];
    unchecked: string | null;
  };
}

export interface AppliedView {
  objects: number;
  annotations: number;
  flattened: number;
  /** The tags of the document (its structure tree) went too. */
  structure: boolean;
}

export interface PlanOptions {
  /** Red, green, blue of the boxes. */
  fill: [number, number, number];
  /** Make the pages that cannot be redacted object by object flat instead. */
  flattenRefused: boolean;
  /** Empty a marked field everywhere when it has widgets elsewhere. */
  clearSharedFields: boolean;
  /** Take out only what lies under the marks, where the engine can: the marked letters of a line
   * of text (the rest of the line stays where it was) and the pixels of a picture under a mark (the
   * rest of the picture stays); everything else a mark touches goes whole. */
  partial: boolean;
  /** The redaction marks another program left in the document and never applied: keep them (the
   * plan is refused while there are any), apply them as marks, or remove them. */
  foreign: ForeignAnswer;
}

/** What to do with the redaction marks another program left unapplied. */
export type ForeignAnswer = "keep" | "apply" | "remove";

export interface RedactApi {
  plan(doc: number, marks: RedactMark[], options: PlanOptions): Promise<PlanView>;
  apply(doc: number, id: string): Promise<AppliedView>;
}

/** Most marks of one redaction (the engine's limit is the same). */
export const MAX_MARKS = 1000;

/** The smallest side of a mark that a drag makes, in points: a click is not a mark. */
export const MIN_MARK_SIDE = 2;

/** The colour of the boxes unless the person picks another. */
export const BLACK: [number, number, number] = [0, 0, 0];

/** The box between two points of a drag, or null when it is too small to be meant. */
export function dragRect(a: [number, number], b: [number, number]): Rect | null {
  const r: Rect = [Math.min(a[0], b[0]), Math.min(a[1], b[1]), Math.max(a[0], b[0]), Math.max(a[1], b[1])];
  if (!r.every(Number.isFinite)) return null;
  if (r[2] - r[0] < MIN_MARK_SIDE || r[3] - r[1] < MIN_MARK_SIDE) return null;
  return r;
}

/**
 * The boxes of a search hit (characters `start` to `start + len` of a page whose characters have
 * the boxes `rects`): one box for each line it runs over. Characters without a box (line breaks)
 * are left out.
 */
export function hitBoxes(rects: Rect[], start: number, len: number): Rect[] {
  const out: Rect[] = [];
  let line: Rect | null = null;
  for (let i = start; i < start + len && i < rects.length; i++) {
    const r = rects[i];
    if (!r || r[2] <= r[0] || r[3] <= r[1]) continue;
    if (line && r[1] < line[3] && line[1] < r[3]) {
      line = [Math.min(line[0], r[0]), Math.min(line[1], r[1]), Math.max(line[2], r[2]), Math.max(line[3], r[3])];
    } else {
      if (line) out.push(line);
      line = [...r];
    }
  }
  if (line) out.push(line);
  return out;
}

/** The boxes of the characters of a page, from the flat list of four numbers each the engine gives. */
export function charRects(flat: number[]): Rect[] {
  const out: Rect[] = [];
  for (let i = 0; i + 3 < flat.length; i += 4) out.push([flat[i], flat[i + 1], flat[i + 2], flat[i + 3]]);
  return out;
}

/** Why a page was refused, in words. */
export const REFUSAL_WORDS: Record<string, string> = {
  unreadable: "something on it could not be placed",
  too_many_annotations: "it has more than 500 annotations",
  hidden_layer: "it draws in a hidden layer",
  pattern_image: "it fills shapes with a pattern that draws an image",
  shared_field: "a marked form field is also shown elsewhere",
  collateral: "removing objects would change what is drawn outside the marks",
  unchecked: "the result could not be checked",
  ink_under_mark: "something is drawn under a mark that cannot be taken out object by object, so a box would only cover it",
  too_small: "a mark is too small to look under (less than about a point across); make it larger",
  too_many_needles: "the marks take more different texts and pictures than one check can look for; mark fewer at once",
  too_many_glyphs: "it has more characters than a check can place",
  foreign_redact: "another program marked text on it for redaction and never applied the marks",
  scattered_text: "the marked text is made of pieces drawn over each other, out of order or turned different ways, which other readers may join differently",
  type3_unmeasured: "it draws with a font whose letters reach outside the boxes they claim, so what lies under a mark cannot be told",
};

const KIND_WORDS: Record<string, [string, string]> = {
  text: ["run of text", "runs of text"],
  image: ["image", "images"],
  path: ["drawing", "drawings"],
  shading: ["shading", "shadings"],
  form: ["group of content", "groups of content"],
  annotation: ["comment", "comments"],
  link: ["link", "links"],
  widget: ["form field", "form fields"],
};

function pagesWord(pages: number[]): string {
  return pages.length === 1 ? `page ${pages[0]}` : `pages ${pages.join(", ")}`;
}

/** What a plan takes out, counted by kind, in words: what goes whole, where only the marked
 * letters of a run of text go (the rest of the run stays), and where only the marked part of a
 * picture goes (the rest of the picture stays). */
export function itemsSummary(plan: PlanView): string {
  const counts = new Map<string, number>();
  for (const i of plan.items) counts.set(i.kind, (counts.get(i.kind) ?? 0) + 1);
  if (counts.size === 0) return "Nothing on the pages meets the marks";
  const letters = counts.get("glyphs") ?? 0;
  counts.delete("glyphs");
  const pixels = counts.get("pixels") ?? 0;
  counts.delete("pixels");
  const parts = [...counts].map(([kind, n]) => {
    const [one, many] = KIND_WORDS[kind] ?? ["object", "objects"];
    return `${n} ${n === 1 ? one : many}`;
  });
  const said: string[] = [];
  if (parts.length > 0) said.push(`${parts.join(", ")}, whole`);
  if (letters > 0) said.push(`the marked letters of text in ${letters} ${letters === 1 ? "place" : "places"}`);
  if (pixels > 0) said.push(`the marked part of ${pixels === 1 ? "a picture" : `${pixels} pictures`}`);
  return `Removes ${said.join(", and ")}`;
}

/** What a plan that takes the tags says. */
export const TAGS_LINE =
  "The tags of the document (its structure tree, which screen readers use) are removed too, because they describe what is removed.";

/** The line the bar shows for a plan: what goes, and that the tags go when they do. */
export function planNote(plan: PlanView): string {
  const first = itemsSummary(plan) + ".";
  return plan.structure ? `${first} ${TAGS_LINE}` : first;
}

/** Everything the person needs to know of a plan before applying it, one line a point. */
export function planLines(plan: PlanView): string[] {
  const lines = [itemsSummary(plan) + "."];
  if (plan.flattened.length > 0) lines.push(`${pagesWord(plan.flattened)} will be turned into images.`.replace(/^./, (c) => c.toUpperCase()));
  for (const r of plan.refusals) {
    lines.push(`Page ${r.page} cannot be redacted object by object: ${REFUSAL_WORDS[r.why] ?? r.why}.`);
  }
  if (plan.structure) lines.push(TAGS_LINE);
  if (plan.alsoOn.length > 0) {
    lines.push(`Some of what goes is also shown on ${pagesWord(plan.alsoOn)}, which stays unless you mark it there too.`);
  }
  if (foreignHelps(plan)) lines.push(FOREIGN_LINE);
  if (!plan.check.clean && plan.refusals.length === 0) {
    if (plan.check.unchecked) {
      lines.push(`The result could not be checked (${plan.check.unchecked}).`);
    } else if (plan.check.findings.some((f) => f.kind === "field")) {
      lines.push(FIELD_LINE);
    } else {
      lines.push("The check of the result still found what is to be removed.");
    }
  }
  return lines;
}

/** What a plan says when the value of a field that goes is still in the document. */
export const FIELD_LINE =
  "A value of a form field that is removed or emptied is still in the document (a list of choices may hold it as one of its options, for example). Turn the pages with that field into images instead (Pages, Turn into images).";

/** What a plan says when the document holds redaction marks of another program. */
export const FOREIGN_LINE =
  "This document holds redaction marks of another program that were never applied: what lies under them is still in the file. Choose to apply them as marks or to remove them.";

/** Whether making the refused pages flat would answer the refusals of a plan. */
export function flattenHelps(plan: PlanView): boolean {
  return plan.refusals.some((r) => r.why !== "shared_field" && r.why !== "foreign_redact");
}

/** Whether the plan was refused for the redaction marks of another program. */
export function foreignHelps(plan: PlanView): boolean {
  return plan.refusals.some((r) => r.why === "foreign_redact");
}

/** The words of the offer to mark what a plan found on other pages too, or null when it found none. */
export function alsoLabel(plan: PlanView): string | null {
  const pages = [...new Set(plan.alsoMarks.map((m) => m.page))].sort((a, b) => a - b);
  if (pages.length === 0) return null;
  return `Mark the same on ${pagesWord(pages)}`;
}

/** The marks (pages from 0, boxes as drawn) of the places a plan found on other pages too. */
export function alsoMarks(plan: PlanView): RedactMark[] {
  return plan.alsoMarks.map((m) => ({ page: m.page - 1, rect: [...m.rect] as Rect }));
}

/** Whether emptying shared fields would answer a refusal of a plan. */
export function clearHelps(plan: PlanView): boolean {
  return plan.refusals.some((r) => r.why === "shared_field");
}

/** What an apply did, in words. */
export function appliedLine(a: AppliedView): string {
  const parts: string[] = [];
  if (a.objects > 0) parts.push(`${a.objects} ${a.objects === 1 ? "object" : "objects"}`);
  if (a.annotations > 0) parts.push(`${a.annotations} ${a.annotations === 1 ? "annotation" : "annotations"}`);
  const removed = parts.length > 0 ? `Removed ${parts.join(" and ")}` : "Covered the marks";
  const flat = a.flattened > 0 ? `; ${a.flattened} ${a.flattened === 1 ? "page was" : "pages were"} turned into images` : "";
  const tags = a.structure ? ", with the tags of the document (the structure tree)" : "";
  return `${removed}${flat}${tags}. Save it as a new file: the original is not changed.`;
}

/** The words of the errors of a redaction. */
export function describeRedactError(code: string, message: string): string {
  switch (code) {
    case "redact_stale":
      return "The document changed since the preview. Preview the redaction again.";
    case "redact_refused":
      return `The redaction cannot be applied: ${message}`;
    case "redact_invalid":
      return "A marked region cannot be used. Mark it again.";
    case "scrub_encrypted":
      return "This document is protected by a password, so nothing can be redacted in it. Make a flat copy instead (Pages, Turn into images).";
    default:
      return message;
  }
}
