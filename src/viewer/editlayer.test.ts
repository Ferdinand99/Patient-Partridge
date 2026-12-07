// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Picture, Rect } from "../lib/edit";
import { EditLayer, type EditLayerEvents } from "./editlayer";

const SIZE = { width: 612, height: 792 };

function item(index: number, rect: Rect, can: Partial<Picture["can"]> = {}): Picture {
  return {
    index,
    token: String(100 + index),
    rect,
    pixels: [2, 2],
    format: "jpeg",
    can: { move: true, resize: true, delete: true, replace: true, ...can },
  };
}

function pointer(type: string, x: number, y: number, extra: Partial<PointerEventInit> = {}): PointerEvent {
  const init = { clientX: x, clientY: y, button: 0, pointerId: 1, bubbles: true, cancelable: true, ...extra };
  return typeof PointerEvent === "function"
    ? new PointerEvent(type, init)
    : (Object.assign(new MouseEvent(type, init), { pointerId: 1 }) as PointerEvent);
}

let page: HTMLElement;
let events: { [K in keyof EditLayerEvents]: ReturnType<typeof vi.fn> };
let layer: EditLayer;

/** A page that is 612 by 792 pixels at the corner of the window: a pixel is a point. */
function makePage(): HTMLElement {
  const el = document.createElement("div");
  el.getBoundingClientRect = () => ({ left: 0, top: 0, width: SIZE.width, height: SIZE.height, right: SIZE.width, bottom: SIZE.height, x: 0, y: 0, toJSON: () => ({}) });
  document.body.append(el);
  return el;
}

beforeEach(() => {
  document.body.replaceChildren();
  page = makePage();
  events = { pageReady: vi.fn(), select: vi.fn(), transform: vi.fn(), remove: vi.fn(), replace: vi.fn() };
  layer = new EditLayer([SIZE], events as unknown as EditLayerEvents);
  layer.mount(0, page);
});

const boxes = () => [...page.querySelectorAll<HTMLElement>(".edit-box")];

describe("the boxes", () => {
  it("asks for the pictures of a page that is mounted and shows them where the engine says", () => {
    expect(events.pageReady).toHaveBeenCalledWith(0);
    layer.show(0, [item(1, [61.2, 79.2, 306, 118.8]), item(4, [0, 0, 612, 396])]);
    const [a, b] = boxes();
    expect([a.style.left, a.style.top, a.style.width, a.style.height]).toEqual(["10%", "10%", "40%", "5%"]);
    expect(b.style.width).toBe("100%");
    expect(a.getAttribute("aria-label")).toBe("Picture 1 on page 1, 245 by 40 points, JPEG, 2 by 2 pixels");
    expect(b.getAttribute("aria-label")).toContain("Picture 2 on page 1");
    expect(a.dataset.index).toBe("1");
    expect(layer.itemsOf(0)).toHaveLength(2);
    expect(layer.mountedPages).toEqual([0]);
  });

  it("does not show a page that is not mounted, and forgets one that is let go of", () => {
    layer.show(3, [item(1, [0, 0, 10, 10])]);
    expect(layer.itemsOf(3)).toEqual([]);
    layer.unmount(0);
    expect(page.querySelector(".edit-layer")).toBeNull();
  });

  it("picks a box with the pointer or the focus and puts handles on it", () => {
    layer.show(0, [item(1, [100, 100, 200, 200]), item(2, [300, 300, 400, 400])]);
    boxes()[0].dispatchEvent(pointer("pointerdown", 150, 150));
    expect(events.select).toHaveBeenLastCalledWith(0, 1);
    expect(boxes()[0].getAttribute("aria-current")).toBe("true");
    expect(boxes()[0].querySelectorAll(".edit-handle")).toHaveLength(8);
    expect(layer.pickedPicture?.index).toBe(1);
    boxes()[1].focus();
    expect(events.select).toHaveBeenLastCalledWith(0, 2);
    expect(boxes()[0].querySelectorAll(".edit-handle")).toHaveLength(0);
    expect(boxes()[1].querySelectorAll(".edit-handle")).toHaveLength(8);
  });

  it("shows no handles on a picture that cannot be resized, and tells the pick that went away", () => {
    layer.show(0, [item(1, [100, 100, 200, 200], { resize: false })]);
    boxes()[0].focus();
    expect(boxes()[0].querySelectorAll(".edit-handle")).toHaveLength(0);
    layer.show(0, []);
    expect(events.select).toHaveBeenLastCalledWith(0, null);
    expect(layer.picked).toBeNull();
  });
});

describe("dragging", () => {
  beforeEach(() => {
    layer.show(0, [item(1, [100, 100, 200, 200])]);
  });

  it("shows a move while the pointer is down and tells it when the pointer goes up", () => {
    const box = boxes()[0];
    box.dispatchEvent(pointer("pointerdown", 150, 150));
    box.dispatchEvent(pointer("pointermove", 170, 165));
    expect(box.style.left).toBe("19.608%");
    box.dispatchEvent(pointer("pointerup", 170, 165));
    expect(events.transform).toHaveBeenCalledWith(0, 1, [120, 115, 220, 215]);
  });

  it("is a pick and not a move when the pointer hardly moves", () => {
    const box = boxes()[0];
    box.dispatchEvent(pointer("pointerdown", 150, 150));
    box.dispatchEvent(pointer("pointermove", 152, 151));
    box.dispatchEvent(pointer("pointerup", 152, 151));
    expect(events.transform).not.toHaveBeenCalled();
  });

  it("resizes with a handle, the opposite corner kept", () => {
    const box = boxes()[0];
    box.focus();
    const handle = box.querySelector<HTMLElement>('[data-handle="se"]');
    expect(handle).not.toBeNull();
    handle?.dispatchEvent(pointer("pointerdown", 200, 200));
    box.dispatchEvent(pointer("pointermove", 230, 220));
    box.dispatchEvent(pointer("pointerup", 230, 220));
    expect(events.transform).toHaveBeenCalledWith(0, 1, [100, 100, 230, 220]);
  });

  it("puts the box back when the pointer is cancelled", () => {
    const box = boxes()[0];
    box.dispatchEvent(pointer("pointerdown", 150, 150));
    box.dispatchEvent(pointer("pointermove", 190, 190));
    box.dispatchEvent(pointer("pointercancel", 190, 190));
    expect(box.style.left).toBe("16.34%");
    expect(events.transform).not.toHaveBeenCalled();
  });

  it("does not move a picture that cannot be moved", () => {
    layer.show(0, [item(1, [100, 100, 200, 200], { move: false })]);
    const box = boxes()[0];
    box.dispatchEvent(pointer("pointerdown", 150, 150));
    box.dispatchEvent(pointer("pointermove", 190, 190));
    box.dispatchEvent(pointer("pointerup", 190, 190));
    expect(events.transform).not.toHaveBeenCalled();
    expect(events.select).toHaveBeenCalledWith(0, 1);
  });

  it("does nothing while a change is under way", () => {
    layer.setHeld(true);
    expect(page.querySelector<HTMLElement>(".edit-layer")?.inert).toBe(true);
    const box = boxes()[0];
    box.dispatchEvent(pointer("pointerdown", 150, 150));
    box.dispatchEvent(pointer("pointermove", 190, 190));
    box.dispatchEvent(pointer("pointerup", 190, 190));
    expect(events.transform).not.toHaveBeenCalled();
  });
});

describe("the keyboard", () => {
  const key = (box: HTMLElement, k: string, extra: KeyboardEventInit = {}) =>
    box.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true, ...extra }));

  beforeEach(() => {
    layer.show(0, [item(1, [100, 100, 200, 200])]);
  });

  it("moves a box by a point with an arrow and by ten with Shift", () => {
    const box = boxes()[0];
    box.focus();
    key(box, "ArrowRight");
    expect(events.transform).toHaveBeenLastCalledWith(0, 1, [101, 100, 201, 200]);
    key(box, "ArrowUp", { shiftKey: true });
    expect(events.transform).toHaveBeenLastCalledWith(0, 1, [100, 90, 200, 190]);
  });

  it("resizes from the bottom right corner with Alt, and by a handle with the arrows", () => {
    const box = boxes()[0];
    box.focus();
    key(box, "ArrowDown", { altKey: true });
    expect(events.transform).toHaveBeenLastCalledWith(0, 1, [100, 100, 200, 201]);
    const handle = box.querySelector<HTMLElement>('[data-handle="nw"]');
    handle?.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", bubbles: true, cancelable: true }));
    expect(events.transform).toHaveBeenLastCalledWith(0, 1, [99, 100, 200, 200]);
  });

  it("deletes with Delete and replaces with Enter on a picked box, and lets go of the pick with Escape", () => {
    const box = boxes()[0];
    box.focus();
    key(box, "Enter");
    expect(events.replace).toHaveBeenCalledWith(0, 1);
    key(box, "Delete");
    expect(events.remove).toHaveBeenCalledWith(0, 1);
    key(box, "Escape");
    expect(events.select).toHaveBeenLastCalledWith(0, null);
    expect(layer.picked).toBeNull();
  });

  it("does what the picture does not allow: nothing", () => {
    layer.show(0, [item(1, [100, 100, 200, 200], { move: false, delete: false, replace: false })]);
    const box = boxes()[0];
    box.focus();
    key(box, "ArrowRight");
    key(box, "Delete");
    key(box, "Enter");
    expect(events.transform).not.toHaveBeenCalled();
    expect(events.remove).not.toHaveBeenCalled();
    expect(events.replace).not.toHaveBeenCalled();
  });

  it("does not move a box past the page", () => {
    layer.show(0, [item(1, [-88, 100, 12, 200])]);
    const box = boxes()[0];
    box.focus();
    key(box, "ArrowLeft");
    expect(events.transform).not.toHaveBeenCalled();
  });
});

describe("the layers that replace each other", () => {
  it("takes over the hold of the layer it replaces and not its pick", () => {
    layer.show(0, [item(1, [100, 100, 200, 200])]);
    boxes()[0].focus();
    layer.setHeld(true);
    const next = new EditLayer([SIZE], events as unknown as EditLayerEvents);
    next.inherit(layer);
    next.mount(0, page);
    expect(page.querySelectorAll<HTMLElement>(".edit-layer")[1].inert).toBe(true);
    expect(next.picked).toBeNull();
  });
});
