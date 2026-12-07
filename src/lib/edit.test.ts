import { describe, expect, it } from "vitest";
import {
  KEEP_ON_PAGE,
  MAX_SIDE,
  MIN_SIDE,
  PICTURE_WORDS,
  describePicture,
  describePictureError,
  moveRect,
  resizeRect,
  roundRect,
  sameRect,
  sameSize,
  type Picture,
} from "./edit";

const PAGE = { width: 612, height: 792 };

const picture = (over: Partial<Picture> = {}): Picture => ({
  index: 3,
  token: "123",
  rect: [10, 20, 210, 120],
  pixels: [640, 480],
  format: "jpeg",
  can: { move: true, resize: true, delete: true, replace: true },
  ...over,
});

describe("moving a box", () => {
  it("moves it by the distance and keeps its size", () => {
    expect(moveRect([10, 20, 110, 70], 5.5, -3, PAGE)).toEqual([15.5, 17, 115.5, 67]);
  });

  it("lets a picture reach over the edge of the page but keeps a part of it on the page", () => {
    const left = moveRect([10, 20, 110, 70], -1000, 0, PAGE);
    expect(left[2]).toBe(KEEP_ON_PAGE);
    expect(left[2] - left[0]).toBe(100);
    const right = moveRect([10, 20, 110, 70], 5000, 0, PAGE);
    expect(right[0]).toBe(PAGE.width - KEEP_ON_PAGE);
    const up = moveRect([10, 20, 110, 70], 0, -1000, PAGE);
    expect(up[3]).toBe(KEEP_ON_PAGE);
    const down = moveRect([10, 20, 110, 70], 0, 5000, PAGE);
    expect(down[1]).toBe(PAGE.height - KEEP_ON_PAGE);
  });

  it("keeps the whole of a picture that is smaller than the part that must stay", () => {
    const tiny = moveRect([10, 10, 14, 14], -100, -100, PAGE);
    expect(tiny).toEqual([0, 0, 4, 4].map((v, i) => (i < 2 ? v - 0 : v)));
  });

  it("rounds to hundredths of a point", () => {
    expect(roundRect([1.004, 2.006, 3.001, 4.999])).toEqual([1, 2.01, 3, 5]);
  });
});

describe("resizing a box by a handle", () => {
  it("moves only the edges of the handle", () => {
    expect(resizeRect([10, 20, 110, 70], "se", 30, 20)).toEqual([10, 20, 140, 90]);
    expect(resizeRect([10, 20, 110, 70], "nw", 5, 5)).toEqual([15, 25, 110, 70]);
    expect(resizeRect([10, 20, 110, 70], "e", 7, 99)).toEqual([10, 20, 117, 70]);
    expect(resizeRect([10, 20, 110, 70], "n", 99, -4)).toEqual([10, 16, 110, 70]);
  });

  it("never makes a side shorter than the engine takes, or longer", () => {
    const small = resizeRect([10, 20, 110, 70], "se", -500, -500);
    expect(small[2] - small[0]).toBe(MIN_SIDE);
    expect(small[3] - small[1]).toBe(MIN_SIDE);
    const flipped = resizeRect([10, 20, 110, 70], "nw", 500, 500);
    expect(flipped).toEqual([109, 69, 110, 70]);
    const big = resizeRect([10, 20, 110, 70], "se", 99_999, 99_999);
    expect(big[2] - big[0]).toBe(MAX_SIDE);
    expect(big[3] - big[1]).toBe(MAX_SIDE);
  });
});

describe("comparing boxes", () => {
  it("tells a move from a resize by the size", () => {
    expect(sameSize([0, 0, 100, 50], [30, 40, 130, 90])).toBe(true);
    expect(sameSize([0, 0, 100, 50], [0, 0, 100.5, 50])).toBe(false);
    expect(sameRect([0, 0, 1, 1], [0.005, 0, 1, 1])).toBe(true);
    expect(sameRect([0, 0, 1, 1], [0.5, 0, 1, 1])).toBe(false);
    expect(sameRect([0, 0, 1, 1], [0.5, 0, 1, 1], 1)).toBe(true);
  });
});

describe("words", () => {
  it("tells a picture by its place, size, format and pixels", () => {
    expect(describePicture(picture(), 2, 0)).toBe("Picture 2 on page 1, 200 by 100 points, JPEG, 640 by 480 pixels");
    expect(describePicture(picture({ format: "flate" }), 1, 4)).toContain("page 5, 200 by 100 points, lossless");
  });

  it("tells the errors of the picture tools in words, with the name of the document", () => {
    expect(describePictureError({ code: "edit_stale", message: "x" }, "a.pdf")).toMatchObject({
      title: "The picture has changed",
    });
    const refused = describePictureError({ code: "edit_refused", message: "the file is not a JPEG picture" }, "a.pdf");
    expect(refused.title).toBe("The picture was not changed");
    expect(refused.detail).toBe('The file is not a JPEG picture. "a.pdf" was not changed.');
    expect(describePictureError({ code: "edit_unexpected", message: "object 2 of a page changed" }, "a.pdf").detail).toContain(
      "took it back",
    );
    expect(describePictureError({ code: "edit_unexpected_kept", message: "" }, "a.pdf").detail).toContain("cannot be saved over the file");
    expect(describePictureError({ code: "pages_not_allowed", message: "" }, "a.pdf").title).toBe("This document does not allow that");
    expect(describePictureError({ code: "edit_file_too_big", message: "" }, "a.pdf").detail).toContain("64 MiB");
    // Anything else is the generic wording.
    expect(describePictureError({ code: "corrupt", message: "" }, "a.pdf").title).toBe("This file cannot be opened");
  });

  it("tells a page that cannot be written back safely in the words of the engine", () => {
    const text = describePictureError(
      { code: "edit_refused", message: "this page can't be edited safely: the page written again is drawn differently (31878 pixels); PDFium would not write it back the way it is drawn, so the picture was not changed" },
      "a.pdf",
    );
    expect(text.title).toBe("The picture was not changed");
    expect(text.detail.startsWith("This page can't be edited safely")).toBe(true);
    expect(text.detail).toContain('"a.pdf" was not changed.');
  });

  it("says that replacing a picture is not redaction and that other places keep the old one", () => {
    expect(PICTURE_WORDS.replaceNote).toContain("not redaction");
    expect(PICTURE_WORDS.replaceNote).toContain("other places that draw the same picture keep the old one");
    expect(PICTURE_WORDS.replaceNote).toContain("so does the file");
  });

  it("uses what the engine says as text, and the sentence is one", () => {
    const text = describePictureError({ code: "edit_refused", message: "<b>no</b>." }, "<i>a</i>.pdf");
    expect(text.detail).toBe('<b>no</b>. "<i>a</i>.pdf" was not changed.');
  });
});
