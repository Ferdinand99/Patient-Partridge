import { describe, expect, it } from "vitest";
import {
  alsoLabel,
  alsoMarks,
  appliedLine,
  charRects,
  clearHelps,
  describeRedactError,
  dragRect,
  FIELD_LINE,
  flattenHelps,
  FOREIGN_LINE,
  foreignHelps,
  hitBoxes,
  itemsSummary,
  planLines,
  planNote,
  TAGS_LINE,
  type PlanView,
  type Rect,
} from "./redact";

function plan(over: Partial<PlanView> = {}): PlanView {
  return {
    id: "1",
    applies: true,
    items: [],
    flattened: [],
    refusals: [],
    alsoOn: [],
    alsoMarks: [],
    structure: false,
    check: { clean: true, findings: [], unchecked: null },
    ...over,
  };
}

describe("marks", () => {
  it("a drag makes a box from either corner, and a click makes none", () => {
    expect(dragRect([10, 20], [30, 50])).toEqual([10, 20, 30, 50]);
    expect(dragRect([30, 50], [10, 20])).toEqual([10, 20, 30, 50]);
    expect(dragRect([10, 20], [11, 50])).toBeNull();
    expect(dragRect([10, 20], [30, 21])).toBeNull();
    expect(dragRect([Number.NaN, 20], [30, 50])).toBeNull();
  });

  it("a hit becomes one box a line, and characters without a box are left out", () => {
    const rects: Rect[] = [
      [10, 10, 15, 20],
      [15, 10, 20, 20],
      [0, 0, 0, 0],
      [10, 30, 16, 40],
      [16, 30, 22, 40],
    ];
    expect(hitBoxes(rects, 0, 5)).toEqual([
      [10, 10, 20, 20],
      [10, 30, 22, 40],
    ]);
    expect(hitBoxes(rects, 1, 1)).toEqual([[15, 10, 20, 20]]);
    expect(hitBoxes(rects, 2, 1)).toEqual([]);
    expect(hitBoxes(rects, 4, 10)).toEqual([[16, 30, 22, 40]]);
  });

  it("the flat list of the engine becomes one box a character", () => {
    expect(charRects([1, 2, 3, 4, 5, 6, 7, 8, 9])).toEqual([
      [1, 2, 3, 4],
      [5, 6, 7, 8],
    ]);
  });
});

describe("plans in words", () => {
  it("counts what goes by kind", () => {
    const p = plan({
      items: [
        { page: 1, kind: "text", rect: [0, 0, 1, 1] },
        { page: 1, kind: "text", rect: [0, 0, 1, 1] },
        { page: 2, kind: "image", rect: [0, 0, 1, 1] },
      ],
    });
    expect(itemsSummary(p)).toBe("Removes 2 runs of text, 1 image, whole");
    expect(itemsSummary(plan())).toBe("Nothing on the pages meets the marks");
  });

  it("says where only the marked letters of text go, and what goes whole", () => {
    const glyphs = (n: number) =>
      Array.from({ length: n }, () => ({ page: 1, kind: "glyphs", rect: [0, 0, 1, 1] as [number, number, number, number] }));
    expect(itemsSummary(plan({ items: glyphs(1) }))).toBe("Removes the marked letters of text in 1 place");
    expect(itemsSummary(plan({ items: glyphs(3) }))).toBe("Removes the marked letters of text in 3 places");
    expect(
      itemsSummary(plan({ items: [...glyphs(2), { page: 1, kind: "image", rect: [0, 0, 1, 1] }] })),
    ).toBe("Removes 1 image, whole, and the marked letters of text in 2 places");
  });

  it("says where only the marked part of a picture goes", () => {
    const item = (kind: string) => ({ page: 1, kind, rect: [0, 0, 1, 1] as [number, number, number, number] });
    expect(itemsSummary(plan({ items: [item("pixels")] }))).toBe("Removes the marked part of a picture");
    expect(itemsSummary(plan({ items: [item("pixels"), item("pixels"), item("glyphs"), item("path")] }))).toBe(
      "Removes 1 drawing, whole, and the marked letters of text in 1 place, and the marked part of 2 pictures",
    );
  });

  it("names refused pages, pages made flat and pages that still show what goes", () => {
    const p = plan({
      applies: false,
      flattened: [3],
      refusals: [{ page: 2, why: "hidden_layer" }],
      alsoOn: [4, 5],
    });
    const lines = planLines(p);
    expect(lines).toContain("Page 3 will be turned into images.");
    expect(lines).toContain("Page 2 cannot be redacted object by object: it draws in a hidden layer.");
    expect(lines.some((l) => l.includes("pages 4, 5"))).toBe(true);
    expect(flattenHelps(p)).toBe(true);
    expect(clearHelps(p)).toBe(false);
    expect(clearHelps(plan({ refusals: [{ page: 1, why: "shared_field" }] }))).toBe(true);
    expect(flattenHelps(plan({ refusals: [{ page: 1, why: "shared_field" }] }))).toBe(false);
  });

  it("says in the list and in the bar when the tags of the document go too", () => {
    const p = plan({ items: [{ page: 1, kind: "text", rect: [0, 0, 1, 1] }], structure: true });
    expect(planLines(p)).toContain(TAGS_LINE);
    expect(planNote(p)).toBe(`Removes 1 run of text, whole. ${TAGS_LINE}`);
    expect(planNote(plan({ items: [{ page: 1, kind: "text", rect: [0, 0, 1, 1] }] }))).toBe("Removes 1 run of text, whole.");
    expect(planLines(plan())).not.toContain(TAGS_LINE);
  });

  it("says when the check did not pass", () => {
    const found = plan({ applies: false, check: { clean: false, findings: [{ place: "bytes", kind: "text", count: 1 }], unchecked: null } });
    expect(planLines(found).pop()).toBe("The check of the result still found what is to be removed.");
    const unchecked = plan({ applies: false, check: { clean: false, findings: [], unchecked: "the file is too large to check" } });
    expect(planLines(unchecked).pop()).toContain("could not be checked");
    // A field value still in the file (a choice that lists it among its options) says what to do.
    const field = plan({ applies: false, check: { clean: false, findings: [{ place: "string", kind: "field", count: 2 }], unchecked: null } });
    expect(planLines(field).pop()).toBe(FIELD_LINE);
  });

  it("offers to mark the same on the pages that still show it, with their boxes", () => {
    const p = plan({
      alsoOn: [3, 2],
      alsoMarks: [
        { page: 3, kind: "text", rect: [1, 2, 3, 4] },
        { page: 2, kind: "text", rect: [5, 6, 7, 8] },
        { page: 3, kind: "image", rect: [9, 9, 20, 20] },
      ],
    });
    expect(alsoLabel(p)).toBe("Mark the same on pages 2, 3");
    expect(alsoLabel(plan({ alsoMarks: [{ page: 4, kind: "text", rect: [0, 0, 1, 1] }] }))).toBe("Mark the same on page 4");
    expect(alsoLabel(plan())).toBeNull();
    expect(alsoMarks(p)).toEqual([
      { page: 2, rect: [1, 2, 3, 4] },
      { page: 1, rect: [5, 6, 7, 8] },
      { page: 2, rect: [9, 9, 20, 20] },
    ]);
  });

  it("asks what to do with redaction marks of another program, and flattening does not answer it", () => {
    const p = plan({ applies: false, refusals: [{ page: 1, why: "foreign_redact" }] });
    expect(foreignHelps(p)).toBe(true);
    expect(flattenHelps(p)).toBe(false);
    expect(clearHelps(p)).toBe(false);
    expect(planLines(p)).toContain(FOREIGN_LINE);
    expect(planLines(p)).toContain(
      "Page 1 cannot be redacted object by object: another program marked text on it for redaction and never applied the marks.",
    );
    expect(foreignHelps(plan())).toBe(false);
    // The new refusals of the engine have words, and making the page flat answers them.
    for (const why of ["ink_under_mark", "too_many_glyphs", "scattered_text", "type3_unmeasured", "too_small", "too_many_needles"]) {
      const q = plan({ applies: false, refusals: [{ page: 2, why }] });
      expect(planLines(q).some((l) => l.startsWith("Page 2 cannot be redacted object by object: ") && !l.endsWith(`${why}.`))).toBe(true);
      expect(flattenHelps(q)).toBe(true);
    }
  });

  it("says what an apply did and that the original stays", () => {
    expect(appliedLine({ objects: 2, annotations: 1, flattened: 0, structure: false })).toBe(
      "Removed 2 objects and 1 annotation. Save it as a new file: the original is not changed.",
    );
    expect(appliedLine({ objects: 0, annotations: 0, flattened: 1, structure: false })).toContain("1 page was turned into images");
    expect(appliedLine({ objects: 1, annotations: 0, flattened: 0, structure: true })).toBe(
      "Removed 1 object, with the tags of the document (the structure tree). Save it as a new file: the original is not changed.",
    );
  });

  it("has words for the errors of a redaction", () => {
    expect(describeRedactError("redact_stale", "x")).toContain("Preview the redaction again");
    expect(describeRedactError("scrub_encrypted", "x")).toContain("flat copy");
    expect(describeRedactError("other", "as it is")).toBe("as it is");
  });
});
