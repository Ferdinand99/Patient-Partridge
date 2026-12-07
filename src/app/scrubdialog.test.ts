// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { askScrub, scrubSummary, SCRUB_PLACES, type ScrubSurvey } from "./scrubdialog";

afterEach(() => {
  document.body.replaceChildren();
});

const survey = (over: Partial<ScrubSurvey> = {}): ScrubSurvey => ({
  counts: [
    { place: "info", count: 1 },
    { place: "metadata", count: 2 },
    { place: "thumbnails", count: 3 },
    { place: "field_values", count: 4 },
  ],
  required: ["thumbnails", "piece_info", "attachments", "scripts", "one_revision", "media"],
  defaults: ["info", "metadata", "outlines", "structure", "destinations", "page_labels", "threads"],
  hiddenLayers: 0,
  hiddenPagesTotal: 0,
  hiddenPages: [],
  ...over,
});

function open(s: ScrubSurvey = survey()) {
  const layer = document.createElement("div");
  layer.hidden = true;
  document.body.append(layer);
  const answer = askScrub({ layer, name: "report.pdf", survey: s });
  const form = layer.querySelector("form") as HTMLFormElement;
  const box = (place: string) => form.querySelector<HTMLInputElement>(`input[value="${place}"]`) as HTMLInputElement;
  const row = (place: string) => box(place).closest("label") as HTMLLabelElement;
  const submit = form.querySelector<HTMLButtonElement>('button[type="submit"]') as HTMLButtonElement;
  const cancel = [...form.querySelectorAll<HTMLButtonElement>("button")].find((b) => b.textContent === "Cancel") as HTMLButtonElement;
  return { layer, form, answer, box, row, submit, cancel };
}

describe("the box for removing hidden data", () => {
  it("lists every kind with how many the document holds, and says what removing does", () => {
    const c = open();
    expect(c.layer.hidden).toBe(false);
    expect(c.form.getAttribute("role")).toBe("dialog");
    expect(c.form.textContent).toMatch(/Remove hidden data/);
    expect(c.form.textContent).toMatch(/report\.pdf/);
    expect(c.form.textContent).toMatch(/cannot be brought back with Undo/);
    expect(c.form.textContent).toMatch(/every save removes the chosen kinds again/);
    expect(c.form.textContent).not.toMatch(/look the same/);
    expect(c.form.querySelectorAll('input[name="scrub-place"]').length).toBe(SCRUB_PLACES.length);
    // Metadata is there or not: a count of its streams would mean nothing.
    expect(c.row("metadata").textContent).toMatch(/found/);
    expect(c.row("metadata").textContent).not.toMatch(/2 found/);
    expect(c.row("info").textContent).toMatch(/1 found/);
    expect(c.row("outlines").textContent).toMatch(/none found/);
    expect(c.row("outlines").classList.contains("scrub-none")).toBe(true);
    // The first choice, not the button that removes.
    expect(document.activeElement).toBe(c.box("info"));
  });

  it("ticks the defaults, fixes what is always removed, and leaves the form and the comments to the person", () => {
    const c = open();
    expect(c.box("info").checked).toBe(true);
    expect(c.box("info").disabled).toBe(false);
    expect(c.box("thumbnails").checked).toBe(true);
    // Fixed, but reached with Tab: a click does not untick it.
    expect(c.box("thumbnails").getAttribute("aria-disabled")).toBe("true");
    c.box("thumbnails").click();
    expect(c.box("thumbnails").checked).toBe(true);
    expect(c.row("thumbnails").textContent).toMatch(/always removed/);
    for (const p of ["field_values", "form", "signatures", "annot_authors", "annot_contents", "popups", "rich_text"]) {
      expect(c.box(p).checked).toBe(false);
    }
  });

  it("answers with the ticked kinds, the fixed ones too", async () => {
    const c = open();
    c.box("info").checked = false;
    c.box("field_values").checked = true;
    c.submit.click();
    const answer = await c.answer;
    expect(answer).toContain("field_values");
    expect(answer).toContain("thumbnails");
    expect(answer).toContain("metadata");
    expect(answer).not.toContain("info");
    expect(answer).not.toContain("form");
    expect(c.layer.hidden).toBe(true);
  });

  it("is cancelled by its button and by Escape", async () => {
    const c = open();
    c.cancel.click();
    expect(await c.answer).toBeNull();
    const d = open();
    d.form.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(await d.answer).toBeNull();
  });

  it("keeps the focus in the box and warns of signatures", () => {
    const c = open(survey({ counts: [{ place: "signatures", count: 1 }] }));
    expect(c.form.querySelector(".scrub-signed")?.textContent).toMatch(/breaks its digital signatures/);
    c.submit.focus();
    c.form.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true }));
    expect(document.activeElement).toBe(c.box("info"));
    expect(open().form.querySelector(".scrub-signed")).toBeNull();
  });

  it("names the pages with hidden layers and says they stay", () => {
    const c = open(survey({ hiddenLayers: 2, hiddenPagesTotal: 3, hiddenPages: [1, 4, 9] }));
    const text = c.form.querySelector(".scrub-layers")?.textContent ?? "";
    expect(text).toMatch(/2 hidden layers/);
    expect(text).toMatch(/pages 1, 4, 9/);
    expect(text).toMatch(/stay in the file/);
    expect(text).toMatch(/flat/);
    expect(open().form.querySelector(".scrub-layers")).toBeNull();
  });

  it("sums up a removal in words, with the layers that stay", () => {
    const text = scrubSummary(survey({ hiddenLayers: 1, hiddenPagesTotal: 1, hiddenPages: [2] }));
    expect(text).toMatch(/Removed: document properties \(1\), xmp metadata, page thumbnails \(3\), what was typed or chosen in form fields \(4\)\./);
    expect(text).toMatch(/every save removes the chosen kinds again/);
    expect(text).toMatch(/page 2/);
    expect(scrubSummary(survey({ counts: [] }))).toMatch(/Nothing of the chosen kinds/);
  });
});
