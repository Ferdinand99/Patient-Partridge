import { expect, test, type Page } from "@playwright/test";

// The picture tools ("Edit pictures"), in a real browser, with the same content security policy as the
// app and a stand-in for the Rust side (e2e/fake-tauri.js with e2e/fake-pages.js on top, which keeps
// the pictures of /docs/pictures.pdf and follows the rules of the engine: a picture is named by its
// place and a token, a change makes a new token, a delete and a replacement keep a copy of the
// document). What the tests read is what a person sees, and what the window sent to the app process.
// The real engine is tried in crates/engine/tests/edit.rs.

type Call = { cmd: string; args: Record<string, unknown> };
type Stand = {
  violations: string[];
  dialog: string[];
  pages: {
    calls: Call[];
    failNext: { cmd: string; error: { code: string; message: string } } | null;
    pictureDialog: string;
  };
};

const errors: string[] = [];

test.beforeEach(async ({ page }) => {
  errors.length = 0;
  page.on("pageerror", (e) => errors.push(e.message));
  await page.addInitScript({ path: "e2e/fake-tauri.js" });
  await page.addInitScript({ path: "e2e/fake-pages.js" });
  await page.goto("/");
});

test.afterEach(async ({ page }) => {
  const violations = await page.evaluate(() => (window as unknown as { __E2E__: Stand }).__E2E__.violations);
  expect(violations, "the content security policy blocked something").toEqual([]);
  expect(errors, "the window reported an error").toEqual([]);
});

const stand = <T>(page: Page, f: (s: Stand) => T): Promise<T> =>
  page.evaluate(`(${f.toString()})(window.__E2E__)`) as Promise<T>;

const sent = (page: Page, cmd: string): Promise<Call[]> =>
  page.evaluate((name) => (window as unknown as { __E2E__: Stand }).__E2E__.pages.calls.filter((c) => c.cmd === name), cmd);

async function openPictures(page: Page, path = "/docs/pictures.pdf") {
  await page.evaluate((p) => ((window as unknown as { __E2E__: Stand }).__E2E__.dialog = [p]), path);
  await page.locator("#empty-open").click();
  await expect(page.locator('.tab-title[aria-selected="true"]')).toHaveText(path.split("/").pop() ?? "");
  await expect(page.locator(".viewer-canvas").first()).toBeAttached();
  await page.locator("#pictures-button").click();
  await expect(page.locator("#picturebar")).toBeVisible();
}

const pageBox = async (page: Page) => {
  const box = await page.locator('.viewer-page[data-page="0"]').boundingBox();
  if (!box) throw new Error("the page is not on screen");
  return box;
};

/** A point given in points from the top left of the first page, as a point of the screen. */
async function at(page: Page, x: number, y: number) {
  const box = await pageBox(page);
  const k = box.width / 612;
  return { x: box.x + x * k, y: box.y + y * k, k };
}

const boxOf = (page: Page, index: number) => page.locator(`.viewer-page[data-page="0"] .edit-box[data-index="${index}"]`);

/** What the first page draws at a point of it, in points: the colour of the canvas there. */
async function colourAt(page: Page, x: number, y: number): Promise<number[]> {
  return page.evaluate(
    ({ x: px, y: py }) => {
      const canvas = document.querySelector<HTMLCanvasElement>('.viewer-page[data-page="0"] canvas');
      if (!canvas) return [];
      const k = canvas.width / 612;
      const data = canvas.getContext("2d")?.getImageData(Math.round(px * k), Math.round(py * k), 1, 1).data;
      return data ? [data[0], data[1], data[2]] : [];
    },
    { x, y },
  );
}

const isRed = (c: number[]) => c[0] > 180 && c[1] < 90 && c[2] < 90;
const isWhite = (c: number[]) => c.every((v) => v > 240);

async function drag(page: Page, from: { x: number; y: number }, by: { x: number; y: number }) {
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move(from.x + by.x / 2, from.y + by.y / 2, { steps: 3 });
  await page.mouse.move(from.x + by.x, from.y + by.y, { steps: 3 });
  await page.mouse.up();
}

test("the button opens a bar, the pictures of the page get a box each, and the note says deleting is not redaction", async ({ page }) => {
  await openPictures(page);
  await expect(page.locator("#pictures-button")).toHaveAttribute("aria-pressed", "true");
  await expect(page.locator(".viewer-page[data-page='0'] .edit-box")).toHaveCount(2);
  await expect(boxOf(page, 1)).toHaveAttribute("aria-label", /Picture 1 on page 1, 200 by 100 points/);
  await expect(page.locator("#picture-note")).toHaveText("Deleting a picture is not redaction.");
  expect((await sent(page, "list_pictures")).length).toBeGreaterThan(0);
  // The buttons that need a picture wait for one to be picked.
  await expect(page.locator("#picture-delete")).toBeDisabled();
  await expect(page.locator("#picture-replace")).toBeDisabled();
  await page.locator("#pictures-button").click();
  await expect(page.locator("#picturebar")).toBeHidden();
  await expect(page.locator(".edit-box")).toHaveCount(0);
});

test("the tools keep the annotation bar and the form designer apart", async ({ page }) => {
  await openPictures(page);
  await page.locator("#annotate-button").click();
  await expect(page.locator("#picturebar")).toBeHidden();
  await expect(page.locator("#annotbar")).toBeVisible();
  await page.locator("#pictures-button").click();
  await expect(page.locator("#annotbar")).toBeHidden();
  await expect(page.locator("#picturebar")).toBeVisible();
});

test("a picture is moved by dragging its box, the page draws it there, and Undo and Redo put it back and forth", async ({ page }) => {
  await openPictures(page);
  const red = await at(page, 100, 120);
  expect(isRed(await colourAt(page, 100, 120))).toBe(true);
  await drag(page, await at(page, 172, 142), { x: 60, y: 40 });
  const [move] = await sent(page, "move_picture");
  expect(move.args).toMatchObject({ page: 0, index: 1, token: "11" });
  const k = red.k;
  expect(Math.abs((move.args.dx as number) - 60 / k)).toBeLessThan(0.1);
  expect(Math.abs((move.args.dy as number) - 40 / k)).toBeLessThan(0.1);
  // The page is drawn again: the red moved right and down.
  const dx = 60 / k;
  const dy = 40 / k;
  await expect.poll(async () => isWhite(await colourAt(page, 76, 96))).toBe(true);
  expect(isRed(await colourAt(page, 76 + dx + 8, 96 + dy + 8))).toBe(true);
  await expect(page.locator("#picture-undo")).toBeEnabled();
  await page.locator("#picture-undo").click();
  await expect.poll(async () => isRed(await colourAt(page, 76, 96))).toBe(true);
  expect(await sent(page, "resize_picture")).toHaveLength(1);
  await page.locator("#picture-redo").click();
  await expect.poll(async () => isWhite(await colourAt(page, 76, 96))).toBe(true);
  // A press that does not move is a pick, not a change.
  const before = (await sent(page, "move_picture")).length;
  await page.mouse.click((await at(page, 330, 300)).x, (await at(page, 330, 300)).y);
  await expect(boxOf(page, 2)).toHaveAttribute("aria-current", "true");
  expect((await sent(page, "move_picture")).length).toBe(before);
});

test("a picture is made bigger by a handle, and the box it has is the one the window asked for", async ({ page }) => {
  await openPictures(page);
  await boxOf(page, 2).click();
  await expect(boxOf(page, 2).locator(".edit-handle")).toHaveCount(8);
  // The picture is 300 to 450 by 242 to 392. The bottom right handle goes 30 points right and 20 down.
  const corner = await at(page, 450, 392);
  await drag(page, corner, { x: 30 * corner.k, y: 20 * corner.k });
  const [resize] = await sent(page, "resize_picture");
  expect(resize.args).toMatchObject({ page: 0, index: 2 });
  const rect = resize.args.rect as number[];
  [300, 242, 480, 412].forEach((v, i) => expect(Math.abs(rect[i] - v)).toBeLessThan(1));
  const shown = await page.evaluate(() => (window as unknown as { __E2E__: Stand }).__E2E__.pages.calls.length);
  expect(shown).toBeGreaterThan(0);
  // Drawn: the blue reaches the new corner.
  await expect.poll(async () => (await colourAt(page, 470, 405))[2] > 180).toBe(true);
});

test("the keyboard moves a picked picture by a point, by ten with Shift, and Delete takes it off", async ({ page }) => {
  await openPictures(page);
  await boxOf(page, 1).focus();
  await expect(boxOf(page, 1)).toHaveAttribute("aria-current", "true");
  await page.keyboard.press("ArrowRight");
  await expect.poll(async () => (await sent(page, "move_picture")).length).toBe(1);
  expect((await sent(page, "move_picture"))[0].args).toMatchObject({ dx: 1, dy: 0 });
  await boxOf(page, 1).focus();
  await page.keyboard.press("Shift+ArrowDown");
  await expect.poll(async () => (await sent(page, "move_picture")).length).toBe(2);
  expect((await sent(page, "move_picture"))[1].args).toMatchObject({ dx: 0, dy: 10 });
  await boxOf(page, 1).focus();
  await page.keyboard.press("Delete");
  await expect.poll(async () => (await sent(page, "delete_picture")).length).toBe(1);
  await expect(page.locator(".viewer-page[data-page='0'] .edit-box")).toHaveCount(1);
  expect(isWhite(await colourAt(page, 120, 120))).toBe(true);
});

test("a delete says once that it is not redaction, and Undo brings the picture back", async ({ page }) => {
  await openPictures(page);
  await boxOf(page, 2).click();
  await page.locator("#picture-delete").click();
  await expect(page.locator(".notice")).toContainText("It is not redaction");
  await expect(page.locator(".notice")).toContainText("if the same picture is drawn somewhere else");
  await page.getByRole("button", { name: "OK" }).click();
  await expect(page.locator(".viewer-page[data-page='0'] .edit-box")).toHaveCount(1);
  await page.locator("#picture-undo").click();
  await expect(page.locator(".viewer-page[data-page='0'] .edit-box")).toHaveCount(2);
  expect((await colourAt(page, 400, 300))[2]).toBeGreaterThan(180);
  // The note is not repeated for the next delete.
  await boxOf(page, 2).click();
  await page.locator("#picture-delete").click();
  await expect(page.locator(".viewer-page[data-page='0'] .edit-box")).toHaveCount(1);
  await expect(page.locator(".notice")).toHaveCount(0);
});

test("a JPEG replaces the picked picture, and cancelling the dialog changes nothing", async ({ page }) => {
  await openPictures(page);
  await boxOf(page, 1).click();
  await stand(page, (s) => (s.pages.pictureDialog = "cancel"));
  await page.locator("#picture-replace").click();
  await expect.poll(async () => (await sent(page, "replace_picture")).length).toBe(1);
  await expect(page.locator("#picture-undo")).toBeDisabled();
  expect(isRed(await colourAt(page, 100, 120))).toBe(true);
  await stand(page, (s) => (s.pages.pictureDialog = "ok"));
  await page.locator("#picture-replace").click();
  await expect.poll(async () => (await sent(page, "replace_picture")).length).toBe(2);
  expect((await sent(page, "replace_picture"))[1].args).toMatchObject({ page: 0, index: 1 });
  // The JPEG is 3 to 2, the box 2 to 1: it is fitted whole, centred, so the sides of the old box are left white.
  await expect.poll(async () => (await colourAt(page, 172, 142))[0] > 200 && (await colourAt(page, 172, 142))[2] < 60).toBe(true);
  expect(isWhite(await colourAt(page, 80, 142))).toBe(true);
  await expect(boxOf(page, 1)).toHaveAttribute("aria-label", /JPEG/);
  // The first replacement in a document says what a replacement is (and is not).
  await expect(page.locator(".notice")).toContainText("fitted whole into the box of the old one");
  await page.getByRole("button", { name: "OK" }).click();
  await page.locator("#picture-undo").click();
  await expect.poll(async () => isRed(await colourAt(page, 100, 120))).toBe(true);
});

test("a picture that the page does not have any more is told, and the boxes are listed again", async ({ page }) => {
  await openPictures(page);
  await boxOf(page, 1).click();
  await stand(page, (s) => (s.pages.failNext = { cmd: "move_picture", error: { code: "edit_stale", message: "the picture is not where it was" } }));
  await page.keyboard.press("ArrowRight");
  await expect(page.locator(".notice")).toContainText("That picture is not where it was");
  await expect(page.locator(".notice")).toContainText("was not changed");
  await page.getByRole("button", { name: "OK" }).click();
  expect((await sent(page, "list_pictures")).length).toBeGreaterThan(1);
  await expect(page.locator("#picture-undo")).toBeDisabled();
});

test("a refusal of the engine is told in its own words and leaves the document as it was", async ({ page }) => {
  await openPictures(page);
  await boxOf(page, 1).click();
  await stand(
    page,
    (s) => (s.pages.failNext = { cmd: "replace_picture", error: { code: "edit_refused", message: "the file is not a JPEG picture" } }),
  );
  await page.locator("#picture-replace").click();
  await expect(page.locator(".notice")).toContainText("The file is not a JPEG picture");
  await page.getByRole("button", { name: "OK" }).click();
  await expect(page.locator("#picture-undo")).toBeDisabled();
});

test("a document that does not allow its pages to be changed lists its pictures with nothing to do", async ({ page }) => {
  await openPictures(page, "/docs/pictures-locked.pdf");
  await expect(page.locator(".viewer-page[data-page='0'] .edit-box")).toHaveCount(2);
  await boxOf(page, 1).click();
  await expect(boxOf(page, 1).locator(".edit-handle")).toHaveCount(0);
  await expect(page.locator("#picture-delete")).toBeDisabled();
  await expect(page.locator("#picture-replace")).toBeDisabled();
  await drag(page, await at(page, 172, 142), { x: 40, y: 40 });
  expect((await sent(page, "move_picture")).length).toBe(0);
});
