import { describe, expect, it } from "vitest";
import { describeError, fileNameOf, isEngineLost, toAppError } from "./errors";

describe("toAppError", () => {
  it("passes the shape Tauri rejects with", () => {
    expect(toAppError({ code: "corrupt", message: "bad" })).toEqual({
      code: "corrupt",
      message: "bad",
    });
  });

  it("wraps other things", () => {
    expect(toAppError(new Error("x"))).toEqual({ code: "internal", message: "x" });
    expect(toAppError("text")).toEqual({ code: "internal", message: "text" });
    expect(toAppError(null).code).toBe("internal");
    expect(toAppError({ code: 4 }).code).toBe("internal");
  });
});

describe("describeError: removing hidden data", () => {
  it("says for every refusal that nothing was removed", () => {
    for (const code of ["scrub_encrypted", "scrub_unreadable", "scrub_unchecked"]) {
      const d = describeError({ code, message: "x" }, "report.pdf");
      expect(d.title).not.toBe("Something went wrong");
      expect(d.detail).toMatch(/nothing was removed/i);
      expect(d.detail).toMatch(/report\.pdf/);
    }
  });
});

describe("describeError: turning pages into images", () => {
  it("says for every refusal that no page was changed", () => {
    for (const code of ["flatten_too_large", "flatten_failed", "flatten_invalid", "flatten_needs_scrub", "flatten_user_unit", "flatten_shared_document"]) {
      const d = describeError({ code, message: "x" }, "report.pdf");
      expect(d.title).not.toBe("Something went wrong");
      expect(d.detail).toMatch(/no page.*was changed/i);
      expect(d.detail).toMatch(/report\.pdf/);
    }
  });
});

describe("describeError: a flatten that needs hidden data removed first", () => {
  it("says what to do", () => {
    const d = describeError({ code: "flatten_needs_scrub", message: "x" }, "report.pdf");
    expect(d.detail).toContain("Remove hidden data first, then turn the pages into images.");
  });

  it("names what else may hold the drawing of the pages", () => {
    const d = describeError({ code: "flatten_shared_document", message: "x" }, "report.pdf");
    expect(d.title).toBe("Something else holds what these pages draw");
    expect(d.detail).toContain("a bookmark, a named destination, a form field or a layer");
    expect(d.detail).toContain("then turn the pages into images");
  });
});

describe("describeError: saving", () => {
  it("has words for every way a save can fail, and says the file was not changed", () => {
    const codes = [
      "save_read_only",
      "save_disk_full",
      "save_write_failed",
      "save_verify_failed",
      "save_protection_lost",
      "save_not_a_file",
      "save_busy",
      "save_failed",
      "save_metadata_not_encrypted",
      "save_too_large",
      "save_source_changed",
      "save_source_touched",
      "save_source_unreadable",
      "save_locked",
      "save_hard_link",
      "save_owner_changes",
      "save_access_kept",
    ];
    for (const code of codes) {
      const d = describeError({ code, message: "detail" }, "tax.pdf");
      expect(d.title, code).not.toBe("Something went wrong");
      expect(d.action).toBe("none");
    }
    for (const code of [
      "save_read_only",
      "save_disk_full",
      "save_verify_failed",
      "save_failed",
      "save_metadata_not_encrypted",
      "save_too_large",
      "save_source_changed",
      "save_source_touched",
      "save_source_unreadable",
      "save_locked",
      "save_hard_link",
      "save_owner_changes",
      "save_access_kept",
    ]) {
      expect(describeError({ code, message: "" }, "tax.pdf").detail, code).toContain('"tax.pdf"');
    }
    expect(describeError({ code: "save_write_failed", message: "no luck" }, "tax.pdf").detail).toContain("no luck");
    const protectedFile = describeError({ code: "save_metadata_not_encrypted", message: "" }, "tax.pdf");
    expect(protectedFile.detail).toContain("saving a copy does not help");
    expect(protectedFile.detail).toContain("Nothing was saved");
  });

  it("says what a change that did too much, or a file that changed before the first change, means", () => {
    const over = describeError({ code: "save_edit_unexpected", message: "" }, "tax.pdf");
    expect(over.detail).toContain('"tax.pdf"');
    expect(over.detail).toContain("Save a copy");
    expect(over.detail).toContain("Nothing was saved");
    const back = describeError({ code: "edit_unexpected", message: "" }, "tax.pdf");
    expect(back.title).toBe("The change was taken back");
    expect(back.detail).toContain("as it was before");
    const kept = describeError({ code: "edit_unexpected_kept", message: "" }, "tax.pdf");
    expect(kept.detail).toContain("could not take that back");
    expect(kept.detail).toContain("Save a copy");
    for (const code of ["source_changed", "source_unreadable"]) {
      const d = describeError({ code, message: "" }, "tax.pdf");
      expect(d.title, code).toBe("The file changed while it was open");
      expect(d.detail, code).toContain("the change was not made");
    }
    // A file over the limit is not kept in memory, and the words for a failed save say so.
    expect(describeError({ code: "save_source_changed", message: "" }, "tax.pdf").detail).toContain("512 MB");
  });

  it("tells a name that is open in another tab, or holds a signature, from other failures and writes nothing", () => {
    const open = describeError({ code: "save_target_open", message: "" }, "tax.pdf");
    expect(open.title).toBe("That file is open");
    expect(open.detail).toContain("another tab");
    expect(open.detail).toContain("Nothing was written");
    const signed = describeError({ code: "save_target_signed", message: "" }, "tax.pdf");
    expect(signed.title).toBe("Choose another name");
    expect(signed.detail).toContain("digital signature");
    expect(signed.detail).toContain("Nothing was written");
    const unreadable = describeError({ code: "save_target_unreadable", message: "" }, "tax.pdf");
    expect(unreadable.title).toBe("That file cannot be read");
    expect(unreadable.detail).toContain("could not be read");
    expect(unreadable.detail).not.toContain("signature");
    expect(unreadable.action).toBe("none");
    expect(open.action).toBe("none");
    expect(signed.action).toBe("none");
  });

  it("shows the engine's own words when a page cannot take another annotation, and the general ones otherwise", () => {
    const full = describeError({
      code: "annotation_refused",
      message: "This page already has as many annotations as Patient Partridge can list, so no more can be added to it.",
    });
    expect(full.title).toBe("No more annotations fit on this page");
    expect(full.detail).toContain("as many annotations as Patient Partridge can list");
    expect(full.detail).toContain("Nothing was added");
    const other = describeError({ code: "annotation_refused", message: "no" });
    expect(other.title).toBe("The annotation was not changed");
  });

  it("explains a block of document details that is too big, and any other failed write generally", () => {
    const big = describeError(
      {
        code: "save_failed",
        message: "an XMP metadata stream of the document is too big to be written safely, so it was not written",
      },
      "tax.pdf",
    );
    expect(big.title).toContain("document details");
    expect(big.detail).toContain('"tax.pdf"');
    expect(big.detail).toContain("Nothing was saved");
    expect(big.detail).toContain("compressed");
    expect(big.detail).toContain("saving a copy does not help");
    expect(big.action).toBe("none");
    const other = describeError({ code: "save_failed", message: "the document could not be written" }, "tax.pdf");
    expect(other.title).toBe("The document could not be written");
  });
});

describe("describeError: a save that ran out of memory", () => {
  it("says there was not enough memory, not that the document is too big", () => {
    const d = describeError(
      { code: "save_too_large", message: "there was not enough memory to finish saving the document" },
      "atlas.pdf",
    );
    expect(d.detail).toContain("not enough memory");
    expect(d.detail).toContain('"atlas.pdf"');
    expect(d.detail).toContain("was not changed");
    expect(`${d.title} ${d.detail}`).not.toMatch(/too big|512 MiB/);
    const big = describeError({ code: "save_too_large", message: "the document is too big to be saved" }, "atlas.pdf");
    expect(big.detail).toContain("512 MiB");
  });
});

describe("describeError: a save that took too long", () => {
  it("says the time ran out, that the file is as it was and that the changes are lost, and counts as a lost engine", () => {
    const error = { code: "save_took_too_long", message: "it was still working" };
    expect(isEngineLost(error)).toBe(true);
    const d = describeError(error, "tax.pdf");
    expect(d.title).toBe("The save took too long");
    expect(d.detail).toContain('"tax.pdf"');
    expect(d.detail).toContain("was not changed");
    expect(d.detail).toContain("changes made since it was opened are lost");
  });
});

describe("describeError: a change to the pages that took too long", () => {
  it("says that it took too long, not that the file may be damaged, and counts as a lost engine", () => {
    const error = { code: "change_took_too_long", message: "a change to the pages took too long" };
    expect(isEngineLost(error)).toBe(true);
    const d = describeError(error, "atlas.pdf");
    expect(d.title).toBe("The change took too long");
    expect(d.detail).toContain('"atlas.pdf"');
    expect(d.detail).toContain("was not changed");
    expect(d.detail).toContain("changes made since it was opened are lost");
    expect(d.detail).not.toContain("damaged");
  });
});

describe("describeError", () => {
  it("asks for a password when the file needs one", () => {
    const d = describeError({ code: "password_required", message: "" }, "tax.pdf");
    expect(d.action).toBe("password");
    expect(d.detail).toContain("tax.pdf");
    expect(d.title.toLowerCase()).toContain("password");
  });

  it("says the password was wrong and asks again", () => {
    const d = describeError({ code: "password_incorrect", message: "" }, "tax.pdf");
    expect(d.action).toBe("password");
    expect(d.title.toLowerCase()).toContain("not correct");
  });

  it("explains a damaged file", () => {
    const d = describeError({ code: "corrupt", message: "" }, "x.pdf");
    expect(d.action).toBe("none");
    expect(d.detail).toContain("damaged");
  });

  it("explains an engine crash and says the app is still running", () => {
    const d = describeError({ code: "engine_stopped", message: "it exited" }, "x.pdf");
    expect(d.action).toBe("retry");
    expect(d.detail).toContain("still running");
    expect(d.detail).toContain('"x.pdf"');
  });

  it("works without a file name", () => {
    expect(describeError({ code: "engine_stopped", message: "" }).detail).toContain("this file");
  });

  it("has a readable fallback for unknown codes", () => {
    const d = describeError({ code: "something_new", message: "details here" });
    expect(d.detail).toBe("details here");
    expect(describeError({ code: "x", message: "" }).detail).not.toBe("");
  });

  it("covers every code the engine can send", () => {
    const codes = [
      "io",
      "corrupt",
      "password_required",
      "password_incorrect",
      "unsupported",
      "unknown_document",
      "page_out_of_range",
      "invalid_request",
      "render_failed",
      "engine_unavailable",
      "sandbox_unavailable",
      "protocol_mismatch",
      "internal",
      "engine_stopped",
    ];
    for (const code of codes) {
      const d = describeError({ code, message: "m" }, "f.pdf");
      expect(d.title.length, code).toBeGreaterThan(0);
      expect(d.detail.length, code).toBeGreaterThan(0);
    }
  });
});

describe("isEngineLost", () => {
  it("is true only when the document went away with the engine", () => {
    expect(isEngineLost({ code: "engine_stopped", message: "" })).toBe(true);
    expect(isEngineLost({ code: "unknown_document", message: "" })).toBe(true);
    expect(isEngineLost({ code: "render_failed", message: "" })).toBe(false);
  });
});

describe("fileNameOf", () => {
  it("handles both separators", () => {
    expect(fileNameOf("C:\\Users\\me\\a b.pdf")).toBe("a b.pdf");
    expect(fileNameOf("/home/me/a.pdf")).toBe("a.pdf");
    expect(fileNameOf("plain.pdf")).toBe("plain.pdf");
  });
});
