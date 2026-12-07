// @vitest-environment jsdom
import { beforeEach, describe, expect, it } from "vitest";
import { askFlatten, flatCopyName, flattenLine, flattenSummary, FLATTEN_NOTE } from "./flattendialog";

function layer(): HTMLElement {
  const el = document.createElement("div");
  el.hidden = true;
  document.body.append(el);
  return el;
}

beforeEach(() => {
  document.body.replaceChildren();
});

describe("the box for turning pages into images", () => {
  it("offers 150 dpi in colour, and says what goes and that it cannot be taken back", async () => {
    const l = layer();
    const answer = askFlatten({ layer: l, name: "book.pdf", count: 2 });
    expect(l.hidden).toBe(false);
    expect(l.textContent).toContain("Turn 2 pages into images");
    expect(l.textContent).toContain(FLATTEN_NOTE);
    expect(l.textContent).toMatch(/cannot be taken back/);
    expect(l.textContent).toContain("Document properties, XMP metadata and bookmark titles stay");
    const dpis = [...l.querySelectorAll<HTMLInputElement>('input[name="flatten-dpi"]')].map((i) => i.value);
    expect(dpis).toEqual(["100", "150", "300"]);
    l.querySelector("form")!.requestSubmit();
    expect(await answer).toEqual({ dpi: 150, gray: false });
    expect(l.hidden).toBe(true);
  });

  it("gives the resolution and the colour chosen", async () => {
    const l = layer();
    const answer = askFlatten({ layer: l, name: "book.pdf", count: 1 });
    l.querySelector<HTMLInputElement>('input[name="flatten-dpi"][value="300"]')!.checked = true;
    l.querySelector<HTMLInputElement>('input[name="flatten-colour"][value="gray"]')!.checked = true;
    l.querySelector("form")!.requestSubmit();
    expect(await answer).toEqual({ dpi: 300, gray: true });
  });

  it("gives nothing when cancelled or closed with Escape", async () => {
    const l = layer();
    const first = askFlatten({ layer: l, name: "book.pdf", count: 1 });
    l.querySelector<HTMLButtonElement>("button.btn-secondary")!.click();
    expect(await first).toBeNull();
    const second = askFlatten({ layer: l, name: "book.pdf", count: 1 });
    l.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(await second).toBeNull();
  });
});

describe("what turning pages into images did", () => {
  it("names what went, the text, and pages drawn at a lower resolution", () => {
    const text = flattenSummary({ pages: 1, lowered: 1, lowestDpi: 117, textPages: 1, links: 2, annotations: 1, fields: 1, structure: true });
    expect(text).toMatch(/^1 page turned into images\./);
    expect(text).toContain("Gone with them: 2 links, 1 comment, 1 form field.");
    expect(text).toContain("The text of 1 page can no longer be selected");
    expect(text).toContain("structure tree) were removed as well");
    expect(text).toContain("1 page was too big for the resolution asked and was drawn at 117 dpi");
    expect(flattenSummary({ pages: 3, lowered: 0, lowestDpi: 150, textPages: 0, links: 0, annotations: 0, fields: 0, structure: false })).toBe(
      "3 pages turned into images.",
    );
  });
});

describe("the line under the toolbar after pages were turned into images", () => {
  const r = { pages: 1, lowered: 0, lowestDpi: 150, textPages: 1, links: 0, annotations: 0, fields: 0, structure: false };
  it("names the pages and what went from them", () => {
    expect(flattenLine(r, [0])).toBe(
      "Page 1 was turned into an image: its text, drawings, images, comments, links and form fields were removed.",
    );
    expect(flattenLine({ ...r, structure: true }, null)).toBe(
      "Every page was turned into an image: their text, drawings, images, comments, links and form fields were removed, with the tags of the document (the structure tree).",
    );
  });
});

describe("the tab of a flat copy", () => {
  it("is named after the document, as a copy with no file of its own", () => {
    expect(flatCopyName("book.pdf")).toBe("book (flat copy)");
    expect(flatCopyName("Notes.PDF")).toBe("Notes (flat copy)");
    expect(flatCopyName("scan")).toBe("scan (flat copy)");
  });
});
