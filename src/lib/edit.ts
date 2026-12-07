// The picture tools in the window: what a picture on a page is, the arithmetic of a box that is
// moved and resized, and the words the tools use. The app process and the engine do the changes
// (src-tauri/src/edit.rs); nothing here touches a document.
//
// Boxes are `[left, top, right, bottom]` in points from the top left of the page as it is drawn.

import { HANDLES, HANDLE_LABELS, type Handle, type Rect } from "./formdesign";
import type { PageSizePt } from "../viewer/layout";
import { describeError, type AppErrorLike } from "./errors";

export { HANDLES, HANDLE_LABELS };
export type { Handle, Rect };

/** How the data of a picture is stored in the file (for a label only). */
export type PictureFormat = "jpeg" | "flate" | "special" | "other";

/** A picture of a page, as the engine lists it. */
export interface Picture {
  /** The place of the picture in the list of the objects of its page. */
  index: number;
  /** The text of a number the engine makes from what the picture is; it is handed back with every change. */
  token: string;
  rect: Rect;
  pixels: [number, number];
  format: PictureFormat;
  can: { move: boolean; resize: boolean; delete: boolean; replace: boolean };
}

/** A picture that was replaced, and the number of the copy of the document before the change. */
export interface Replaced {
  item: Picture;
  snapshot: number;
}

/** The commands of the picture tools in the app process (src-tauri/src/edit.rs). */
export interface PictureToolsApi {
  listPictures(doc: number, page: number): Promise<Picture[]>;
  movePicture(doc: number, page: number, index: number, token: string, dx: number, dy: number): Promise<Picture>;
  resizePicture(doc: number, page: number, index: number, token: string, rect: Rect): Promise<Picture>;
  /** Takes a picture off the page: the answer is the number of the copy of the document before. */
  deletePicture(doc: number, page: number, index: number, token: string): Promise<number>;
  /** Asks which JPEG to use (the app opens the dialog); null when the dialog is cancelled. */
  replacePicture(doc: number, page: number, index: number, token: string): Promise<Replaced | null>;
}

/** The smallest side of a picture, in points (the engine's limit). */
export const MIN_SIDE = 1;
/** The largest side of a picture, in points (the engine's limit). */
export const MAX_SIDE = 14_400;
/** How much of a picture must stay on the page when it is moved, in points. */
export const KEEP_ON_PAGE = 12;

/** A distance, in points, below which two boxes are the same. */
export const SAME = 0.01;

const round = (v: number): number => Math.round(v * 100) / 100;

export function roundRect(r: Rect): Rect {
  return [round(r[0]), round(r[1]), round(r[2]), round(r[3])];
}

export const width = (r: Rect): number => r[2] - r[0];
export const height = (r: Rect): number => r[3] - r[1];

export function sameRect(a: Rect, b: Rect, tolerance = SAME): boolean {
  return a.every((v, i) => Math.abs(v - b[i]) <= tolerance);
}

/** True when two boxes have the same size and only the place differs. */
export function sameSize(a: Rect, b: Rect): boolean {
  return Math.abs(width(a) - width(b)) <= SAME && Math.abs(height(a) - height(b)) <= SAME;
}

const clamp = (v: number, low: number, high: number): number => Math.min(Math.max(v, low), high);

/**
 * A box moved by (`dx`, `dy`). A picture may reach over the edge of the page, but not so far that
 * it cannot be got back: at least `KEEP_ON_PAGE` points of it (or the whole of a smaller one) stay
 * on the page.
 */
export function moveRect(r: Rect, dx: number, dy: number, page: PageSizePt): Rect {
  const w = width(r);
  const h = height(r);
  const keepX = Math.min(KEEP_ON_PAGE, w);
  const keepY = Math.min(KEEP_ON_PAGE, h);
  const left = clamp(r[0] + dx, keepX - w, page.width - keepX);
  const top = clamp(r[1] + dy, keepY - h, page.height - keepY);
  return roundRect([left, top, left + w, top + h]);
}

/**
 * A box with one handle moved by (`dx`, `dy`): no side shorter than `MIN_SIDE` or longer than
 * `MAX_SIDE`, the edges that are not moved where they were.
 */
export function resizeRect(r: Rect, handle: Handle, dx: number, dy: number): Rect {
  let [l, t, rt, b] = r;
  if (handle.includes("w")) l = clamp(l + dx, rt - MAX_SIDE, rt - MIN_SIDE);
  if (handle.includes("e")) rt = clamp(rt + dx, l + MIN_SIDE, l + MAX_SIDE);
  if (handle.includes("n")) t = clamp(t + dy, b - MAX_SIDE, b - MIN_SIDE);
  if (handle.includes("s")) b = clamp(b + dy, t + MIN_SIDE, t + MAX_SIDE);
  return roundRect([l, t, rt, b]);
}

const FORMAT_NAMES: Record<PictureFormat, string> = {
  jpeg: "JPEG",
  flate: "lossless",
  special: "another format",
  other: "uncompressed",
};

export function formatName(format: PictureFormat): string {
  return FORMAT_NAMES[format];
}

/** The place of a picture in words, for a screen reader: "Picture 2 on page 1, 200 by 100 points, JPEG". */
export function describePicture(p: Picture, number: number, page: number): string {
  const w = Math.round(width(p.rect));
  const h = Math.round(height(p.rect));
  return `Picture ${number} on page ${page + 1}, ${w} by ${h} points, ${formatName(p.format)}, ${p.pixels[0]} by ${p.pixels[1]} pixels`;
}

export const PICTURE_WORDS = {
  open: "Edit pictures: pick a picture on the page to move it, resize it, replace it or delete it.",
  none: "There are no pictures on this page that can be edited here.",
  /** Said in the bar all the time while the tools are on. */
  barNote: "Deleting a picture is not redaction.",
  deleteTitle: "What deleting a picture does",
  deleteNote:
    "Deleting takes this picture off this place on this page. It is not redaction: if the same picture is drawn somewhere else, in this document or on another page, it stays there, and the file may keep other copies of it, such as the thumbnail of a page. Nothing here hides a picture for good.",
  replaceNote:
    "A picture is replaced by a JPEG file only. It is fitted whole into the box of the old one, with its own proportions. Pictures drawn inside a form of the page are not listed, and a picture that belongs to a layer that can be switched off cannot be replaced. Replacing is not redaction: other places that draw the same picture keep the old one, and so does the file as long as one of them does.",
  signed:
    "This file was signed here. Changing a picture would break the signature, so the picture tools are off for it.",
  tooMany: "This page has more pictures than the picture tools list, so none of them can be edited here.",
  gone: "That picture is not where it was: the page has changed. The pictures are listed again.",
  notThere: "The picture is not where this change left it, so the change was not taken back.",
} as const;

function capital(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

function sentence(text: string): string {
  const t = capital(text.trim());
  return /[.!?]$/.test(t) ? t : `${t}.`;
}

/** Words for an error of a picture tool. `name` is the document, as a person knows it. */
export function describePictureError(error: AppErrorLike, name: string): { title: string; detail: string } {
  switch (error.code) {
    case "edit_stale":
      return { title: "The picture has changed", detail: `${PICTURE_WORDS.gone} "${name}" was not changed.` };
    case "edit_refused":
      return {
        title: "The picture was not changed",
        detail: `${error.message ? sentence(error.message) : "The picture cannot be changed that way."} "${name}" was not changed.`,
      };
    case "edit_unexpected":
      return {
        title: "The change was taken back",
        detail: `The change to the picture would also have changed other parts of the page${error.message ? ` (${error.message})` : ""}, so Patient Partridge took it back. "${name}" is as it was before.`,
      };
    case "edit_unexpected_kept":
      return {
        title: "A change did more than it should",
        detail: `The change also changed other parts of "${name}", and Patient Partridge could not take that back. No more pictures can be changed here, and the document cannot be saved over the file. Save a copy and check it, or close the tab without saving.`,
      };
    case "pages_not_allowed":
      return {
        title: "This document does not allow that",
        detail: `${error.message ? sentence(error.message) : "The permissions of the document do not allow its pictures to be changed."} "${name}" was not changed.`,
      };
    case "edit_file_unreadable":
      return { title: "The picture file could not be read", detail: `${sentence(error.message || "The picture file could not be read.")} "${name}" was not changed.` };
    case "edit_file_too_big":
      return { title: "The picture file is too big", detail: `A picture file can be at most 64 MiB. "${name}" was not changed.` };
    default: {
      const text = describeError(error, name);
      return { title: text.title, detail: text.detail };
    }
  }
}
