// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Picture, PictureToolsApi, Rect } from "../lib/edit";
import type { EditLayer } from "../viewer/editlayer";
import { EditHistory, type Edit } from "./history";
import type { PageOps } from "./pageops";
import { PictureEditor, type PictureTarget } from "./picturetools";

const SIZE = { width: 612, height: 792 };

const picture = (index: number, rect: Rect, over: Partial<Picture> = {}): Picture => ({
  index,
  token: `t${index}`,
  rect,
  pixels: [2, 2],
  format: "flate",
  can: { move: true, resize: true, delete: true, replace: true },
  ...over,
});

interface Fake {
  editor: PictureEditor;
  api: { [K in keyof PictureToolsApi]: ReturnType<typeof vi.fn> };
  history: EditHistory;
  notices: { title: string; detail: string }[];
  announced: string[];
  layer(): EditLayer;
  ops: { change: ReturnType<typeof vi.fn>; snapshotStep: ReturnType<typeof vi.fn>; step: ReturnType<typeof vi.fn> };
  invalidated: number[];
  lost: ReturnType<typeof vi.fn>;
  target: PictureTarget;
  setLayer(): void;
  page: HTMLElement;
}

function make(list: Picture[] = [picture(1, [100, 100, 300, 200]), picture(2, [320, 300, 420, 400])]): Fake {
  document.body.replaceChildren();
  const page = document.createElement("div");
  page.getBoundingClientRect = () => ({ left: 0, top: 0, width: 612, height: 792, right: 612, bottom: 792, x: 0, y: 0, toJSON: () => ({}) });
  document.body.append(page);
  let layer: EditLayer | null = null;
  const invalidated: number[] = [];
  const view = {
    setEditing(maker: ((pages: typeof SIZE[]) => EditLayer) | null) {
      layer?.destroy();
      layer = maker ? maker([SIZE]) : null;
      layer?.mount(0, page);
    },
    get editLayer() {
      return layer;
    },
    invalidatePage: (p: number) => void invalidated.push(p),
  };
  const history = new EditHistory();
  const target = { doc: 7, name: "a.pdf", pages: [SIZE], history, view, signed: false } as unknown as PictureTarget;
  const api = {
    listPictures: vi.fn(async () => structuredClone(list)),
    movePicture: vi.fn(async (_d: number, _p: number, index: number, _t: string, dx: number, dy: number) => {
      const p = list.find((x) => x.index === index) as Picture;
      p.rect = [p.rect[0] + dx, p.rect[1] + dy, p.rect[2] + dx, p.rect[3] + dy];
      p.token += "m";
      return structuredClone(p);
    }),
    resizePicture: vi.fn(async (_d: number, _p: number, index: number, _t: string, rect: Rect) => {
      const p = list.find((x) => x.index === index) as Picture;
      p.rect = rect;
      p.token += "r";
      return structuredClone(p);
    }),
    deletePicture: vi.fn(async () => 5),
    replacePicture: vi.fn(async () => ({ item: picture(1, [110, 100, 290, 200], { format: "jpeg" }), snapshot: 6 })),
  };
  const notices: { title: string; detail: string }[] = [];
  const announced: string[] = [];
  // The page ops run the work at once, as a page tool does when nothing else is going on.
  const ops = {
    change: vi.fn(async (_doc: number, _title: string, work: (t: PictureTarget, release: () => void) => Promise<unknown>) =>
      work(target, () => undefined),
    ),
    snapshotStep: vi.fn((_doc: number, label: string, first: number): Edit => ({ label, undo: () => undefined, redo: () => void first })),
    step: vi.fn(async (_doc: number, work: () => Promise<unknown>) => work()),
  };
  const lost = vi.fn(async () => undefined);
  const editor = new PictureEditor(api as unknown as PictureToolsApi, {
    target: () => target,
    targetOf: (doc) => (doc === 7 ? target : null),
    ops: ops as unknown as PageOps,
    notice: async (options) => {
      notices.push({ title: options.title, detail: options.detail });
      return { button: "ok" } as never;
    },
    announce: (text) => void announced.push(text),
    changed: () => undefined,
    lost,
    pageChanged: () => undefined,
  });
  return {
    editor,
    api,
    history,
    notices,
    announced,
    layer: () => layer as unknown as EditLayer,
    ops,
    invalidated,
    lost,
    target,
    setLayer: () => undefined,
    page,
  };
}

const settle = async () => {
  for (let i = 0; i < 10; i++) await Promise.resolve();
  await new Promise((r) => setTimeout(r, 0));
};

const open = async (f: Fake) => {
  f.editor.openMode();
  await settle();
};

const box = (f: Fake, index: number) => f.page.querySelector<HTMLElement>(`.edit-box[data-index="${index}"]`) as HTMLElement;
const key = (el: HTMLElement, k: string, extra: KeyboardEventInit = {}) =>
  el.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true, ...extra }));

let f: Fake;
beforeEach(() => {
  f = make();
});

describe("the mode", () => {
  it("lists the pictures of the pages in front when it opens and shows a box for each", async () => {
    await open(f);
    expect(f.editor.open).toBe(true);
    expect(f.api.listPictures).toHaveBeenCalledWith(7, 0);
    expect(f.page.querySelectorAll(".edit-box")).toHaveLength(2);
    expect(f.editor.note).toBe("Deleting a picture is not redaction.");
  });

  it("takes the layer off when it closes", async () => {
    await open(f);
    f.editor.closeMode();
    expect(f.editor.open).toBe(false);
    expect(f.page.querySelector(".edit-layer")).toBeNull();
  });

  it("is not on for a file that was signed here", () => {
    f.target.signed = true;
    f.editor.openMode();
    expect(f.layer()).toBeNull();
  });

  it("knows when a picture is picked, and what can be done with it", async () => {
    await open(f);
    expect(f.editor.canRemove).toBe(false);
    box(f, 1).focus();
    expect(f.editor.canRemove).toBe(true);
    expect(f.editor.canReplace).toBe(true);
  });
});

describe("a move and a resize", () => {
  it("is a move by the distance when the size is the same, and one step of the history", async () => {
    await open(f);
    box(f, 1).focus();
    key(box(f, 1), "ArrowRight", { shiftKey: true });
    await settle();
    expect(f.api.movePicture).toHaveBeenCalledWith(7, 0, 1, "t1", 10, 0);
    expect(f.api.resizePicture).not.toHaveBeenCalled();
    expect(f.history.undoLabel).toBe("Move picture");
    expect(f.invalidated).toEqual([0]);
    // The box is where the engine says, with the token it gave.
    expect(f.layer().itemsOf(0)[0].rect).toEqual([110, 100, 310, 200]);
    expect(f.layer().itemsOf(0)[0].token).toBe("t1m");
  });

  it("is a resize to the box when the size differs", async () => {
    await open(f);
    box(f, 1).focus();
    key(box(f, 1), "ArrowDown", { altKey: true });
    await settle();
    expect(f.api.resizePicture).toHaveBeenCalledWith(7, 0, 1, "t1", [100, 100, 300, 201]);
    expect(f.history.undoLabel).toBe("Resize picture");
  });

  it("is taken back by putting the picture in the box it had, with the token it has then", async () => {
    await open(f);
    box(f, 1).focus();
    key(box(f, 1), "ArrowRight");
    await settle();
    await f.history.undo();
    expect(f.api.resizePicture).toHaveBeenLastCalledWith(7, 0, 1, "t1m", [100, 100, 300, 200]);
    await f.history.redo();
    expect(f.api.resizePicture).toHaveBeenLastCalledWith(7, 0, 1, "t1mr", [101, 100, 301, 200]);
    expect(f.ops.step).toHaveBeenCalledTimes(2);
  });

  it("is not taken back when the picture is not where the change left it", async () => {
    await open(f);
    box(f, 1).focus();
    key(box(f, 1), "ArrowRight");
    await settle();
    // Something else moved it since.
    f.api.listPictures.mockResolvedValueOnce([picture(1, [150, 150, 350, 250]), picture(2, [320, 300, 420, 400])]);
    await expect(f.history.undo()).rejects.toMatchObject({ code: "edit_stale" });
    expect(f.api.resizePicture).not.toHaveBeenCalled();
  });

  it("is told, and the boxes are listed again, when the engine refuses", async () => {
    await open(f);
    box(f, 1).focus();
    f.api.movePicture.mockRejectedValueOnce({ code: "edit_stale", message: "x" });
    const listed = f.api.listPictures.mock.calls.length;
    key(box(f, 1), "ArrowRight");
    await settle();
    expect(f.notices).toHaveLength(1);
    expect(f.notices[0].title).toBe("The picture has changed");
    expect(f.notices[0].detail).toContain('"a.pdf" was not changed');
    expect(f.history.undoDepth).toBe(0);
    expect(f.api.listPictures.mock.calls.length).toBeGreaterThan(listed);
  });

  it("leaves a lost engine to the page tools", async () => {
    await open(f);
    box(f, 1).focus();
    f.api.movePicture.mockRejectedValueOnce({ code: "engine_stopped", message: "gone" });
    key(box(f, 1), "ArrowRight");
    await settle();
    expect(f.lost).toHaveBeenCalledWith(7, { code: "engine_stopped", message: "gone" });
    expect(f.notices).toHaveLength(0);
  });
});

describe("a delete", () => {
  it("goes back to the copy of the document the engine kept, says once that it is not redaction, and lists the page again", async () => {
    await open(f);
    box(f, 1).focus();
    key(box(f, 1), "Delete");
    await settle();
    expect(f.api.deletePicture).toHaveBeenCalledWith(7, 0, 1, "t1");
    expect(f.ops.snapshotStep).toHaveBeenCalledWith(7, "Delete picture", 5);
    expect(f.history.undoLabel).toBe("Delete picture");
    expect(f.notices).toHaveLength(1);
    expect(f.notices[0].title).toBe("What deleting a picture does");
    expect(f.notices[0].detail).toContain("It is not redaction");
    box(f, 2).focus();
    key(box(f, 2), "Delete");
    await settle();
    expect(f.notices).toHaveLength(1);
    expect(f.history.undoDepth).toBe(2);
  });

  it("does not delete what the engine says cannot be deleted", async () => {
    f = make([picture(1, [100, 100, 300, 200], { can: { move: true, resize: true, delete: false, replace: true } })]);
    await open(f);
    box(f, 1).focus();
    key(box(f, 1), "Delete");
    await settle();
    expect(f.api.deletePicture).not.toHaveBeenCalled();
  });
});

describe("a replacement", () => {
  it("asks the app process for the file, and is one step that goes back to the copy", async () => {
    await open(f);
    box(f, 1).focus();
    key(box(f, 1), "Enter");
    await settle();
    expect(f.api.replacePicture).toHaveBeenCalledWith(7, 0, 1, "t1");
    expect(f.ops.snapshotStep).toHaveBeenCalledWith(7, "Replace picture", 6);
    expect(f.history.undoLabel).toBe("Replace picture");
    expect(f.notices[0].title).toBe("How a picture is replaced");
  });

  it("changes nothing when the dialog is cancelled", async () => {
    await open(f);
    box(f, 1).focus();
    f.api.replacePicture.mockResolvedValueOnce(null);
    key(box(f, 1), "Enter");
    await settle();
    expect(f.history.undoDepth).toBe(0);
    expect(f.notices).toHaveLength(0);
  });

  it("tells a JPEG that was refused, in the words of the engine", async () => {
    await open(f);
    box(f, 1).focus();
    f.api.replacePicture.mockRejectedValueOnce({ code: "edit_refused", message: "the file is not a JPEG picture" });
    f.editor.replacePicked();
    await settle();
    expect(f.notices[0].detail).toBe('The file is not a JPEG picture. "a.pdf" was not changed.');
    expect(f.history.undoDepth).toBe(0);
  });
});

describe("tabs and pages", () => {
  it("follows the document in front and forgets one that was closed", async () => {
    await open(f);
    f.editor.forget(7);
    expect(f.editor.canRemove).toBe(false);
    f.editor.followTab();
    await settle();
    expect(f.page.querySelectorAll(".edit-box")).toHaveLength(2);
  });

  it("drops the pick when the pages of the document change", async () => {
    await open(f);
    box(f, 1).focus();
    expect(f.editor.canRemove).toBe(true);
    f.editor.pagesChanged(8);
    f.editor.removePicked();
    await settle();
    expect(f.api.deletePicture).toHaveBeenCalledTimes(1);
    f.api.deletePicture.mockClear();
    box(f, 1).focus();
    f.editor.pagesChanged(7);
    f.editor.removePicked();
    await settle();
    expect(f.api.deletePicture).not.toHaveBeenCalled();
  });
});
