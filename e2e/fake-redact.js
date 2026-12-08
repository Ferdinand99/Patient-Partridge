// A stand-in for the redaction commands of the app process (src-tauri/src/redact.rs), on top of
// e2e/fake-tauri.js and e2e/fake-pages.js: `redact_plan` takes the marks as they come and answers
// with an item for each (a run of text under it), and refuses a mark on the right half of a page (as
// if the page drew in a hidden layer) unless the pages it refuses are to be made flat; `redact_apply` takes the last plan once. What the window
// sent is in `__E2E__.redact.calls`. The real engine is tried in crates/engine/tests/redact.rs.
(() => {
  const base = window.__TAURI_INTERNALS__;
  const baseInvoke = base.invoke;
  const stand = window.__E2E__;
  const rd = { calls: [], next: 1, last: null, failNext: null };
  stand.redact = rd;

  base.invoke = async (cmd, args = {}, options) => {
    if (cmd !== "redact_plan" && cmd !== "redact_apply") return baseInvoke(cmd, args, options);
    rd.calls.push({ cmd, args: structuredClone(args) });
    if (rd.failNext && rd.failNext.cmd === cmd) {
      const { error } = rd.failNext;
      rd.failNext = null;
      throw error;
    }
    if (cmd === "redact_plan") {
      const refusals = [];
      const flattened = [];
      const refused = (m) => m.rect[0] > 306;
      // A mark at the left edge of a page stands for a document with redaction marks of another
      // program: the plan is refused on that page until the window says to apply or remove them.
      for (const m of args.marks) {
        if (m.rect[2] < 100 && args.foreign === "keep" && !refusals.some((r) => r.page === m.page + 1)) {
          refusals.push({ page: m.page + 1, why: "foreign_redact" });
        }
      }
      // A mark near the top of a page takes text that the page also shows lower down.
      const alsoMarks = args.marks
        .filter((m) => m.rect[1] < 80 && !args.marks.some((o) => o.rect[1] >= 300 && o.page === m.page))
        .map((m) => ({ page: m.page + 1, kind: "text", rect: [m.rect[0], 400, m.rect[2], 420] }));
      for (const m of args.marks) {
        if (!refused(m)) continue;
        if (args.flattenRefused) {
          if (!flattened.includes(m.page + 1)) flattened.push(m.page + 1);
        } else if (!refusals.some((r) => r.page === m.page + 1)) {
          refusals.push({ page: m.page + 1, why: "hidden_layer" });
        }
      }
      const items = args.marks
        .filter((m) => !refused(m))
        .map((m) => ({ page: m.page + 1, kind: "text", rect: [m.rect[0] - 5, m.rect[1], m.rect[2] + 20, m.rect[3]] }));
      const id = String(rd.next++);
      const applies = refusals.length === 0;
      rd.last = applies ? id : null;
      return {
        id,
        applies,
        items,
        flattened,
        refusals,
        alsoOn: [...new Set(alsoMarks.map((m) => m.page))],
        alsoMarks,
        structure: false,
        check: applies
          ? { clean: true, findings: [], unchecked: null }
          : { clean: false, findings: [], unchecked: "a redacted region could not be checked" },
      };
    }
    if (args.id !== rd.last) throw { code: "redact_stale", message: "stale" };
    rd.last = null;
    return { objects: 1, annotations: 0, flattened: 0, structure: false };
  };
})();
