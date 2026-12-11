import { expect, test, type Page } from "@playwright/test";

// Redaction of whole objects ("Redact"), in a real browser, with the content security policy of the
// app and a stand-in for the Rust side (e2e/fake-redact.js on top of e2e/fake-pages.js). A drag marks
// a region, Preview shows what goes whole, Redact applies it after a yes; a refused page offers to be
// turned into an image. What is taken out never reaches the window: it sees boxes and kinds.

type Call = { cmd: string; args: Record<string, unknown> };
type Stand = { violations: string[]; dialog: string[]; redact: { calls: Call[] } };

const errors: string[] = [];

test.beforeEach(async ({ page }) => {
  errors.length = 0;
  page.on("pageerror", (e) => errors.push(e.message));
  await page.addInitScript({ path: "e2e/fake-tauri.js" });
  await page.addInitScript({ path: "e2e/fake-pages.js" });
  await page.addInitScript({ path: "e2e/fake-redact.js" });
  await page.goto("/");
});

test.afterEach(async ({ page }) => {
  const violations = await page.evaluate(() => (window as unknown as { __E2E__: Stand }).__E2E__.violations);
  expect(violations, "the content security policy blocked something").toEqual([]);
  expect(errors, "the window reported an error").toEqual([]);
});

const calls = (page: Page, cmd: string): Promise<Call[]> =>
  page.evaluate((name) => (window as unknown as { __E2E__: Stand }).__E2E__.redact.calls.filter((c) => c.cmd === name), cmd);

async function openRedaction(page: Page, path = "/docs/pictures.pdf") {
  await page.evaluate((p) => ((window as unknown as { __E2E__: Stand }).__E2E__.dialog = [p]), path);
  await page.locator("#empty-open").click();
  await expect(page.locator('.tab-title[aria-selected="true"]')).toHaveText(path.split("/").pop() ?? "");
  await expect(page.locator(".viewer-canvas").first()).toBeAttached();
  await page.locator("#redact-button").click();
  await expect(page.locator("#redactbar")).toBeVisible();
}

/** Drags on page `n` from (x0, y0) to (x1, y1), given in fractions of the page. */
async function drag(page: Page, n: number, from: [number, number], to: [number, number]) {
  const el = page.locator(`.viewer-page[data-page="${n}"] .redact-layer`);
  await el.waitFor();
  const box = await el.boundingBox();
  if (!box) throw new Error("the page is not on screen");
  await page.mouse.move(box.x + box.width * from[0], box.y + box.height * from[1]);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * to[0], box.y + box.height * to[1], { steps: 4 });
  await page.mouse.up();
}

test("a dragged region is previewed and redacted after a yes", async ({ page }) => {
  await openRedaction(page);
  await expect(page.locator("#redact-preview")).toBeDisabled();
  await drag(page, 0, [0.2, 0.2], [0.5, 0.3]);
  await expect(page.locator(".redact-mark")).toHaveCount(1);
  await expect(page.locator("#redact-count")).toHaveText("1 region marked");
  await page.locator("#redact-preview").click();
  await expect(page.locator(".redact-item")).toHaveCount(1);
  await expect(page.locator("#redact-note")).toHaveText("Removes 1 run of text, whole.");
  const [plan] = await calls(page, "redact_plan");
  const marks = plan.args.marks as { page: number; rect: number[] }[];
  expect(marks).toHaveLength(1);
  expect(marks[0].page).toBe(0);
  expect(marks[0].rect[2]).toBeGreaterThan(marks[0].rect[0]);
  expect(plan.args.partial).toBe(true);
  await page.locator("#redact-apply").click();
  await page.getByRole("button", { name: "Redact", exact: true }).last().click();
  await expect.poll(async () => (await calls(page, "redact_apply")).length).toBe(1);
  await expect(page.locator(".redact-mark")).toHaveCount(0);
  await expect(page.locator("#redact-note")).toContainText("Save it as a new file");
});

test("only the marked letters of text are asked for until that choice is taken off", async ({ page }) => {
  await openRedaction(page);
  await expect(page.locator("#redact-partial")).toBeChecked();
  await drag(page, 0, [0.2, 0.2], [0.5, 0.3]);
  await page.locator("#redact-preview").click();
  await expect.poll(async () => (await calls(page, "redact_plan")).length).toBe(1);
  await page.locator("#redact-partial").uncheck();
  await page.locator("#redact-preview").click();
  await expect.poll(async () => (await calls(page, "redact_plan")).length).toBe(2);
  const [first, second] = await calls(page, "redact_plan");
  expect(first.args.partial).toBe(true);
  expect(second.args.partial).toBe(false);
});

test("a mark is taken away with its cross, and a new mark drops the preview", async ({ page }) => {
  await openRedaction(page);
  await drag(page, 0, [0.2, 0.2], [0.5, 0.3]);
  await drag(page, 0, [0.2, 0.35], [0.5, 0.42]);
  await expect(page.locator(".redact-mark")).toHaveCount(2);
  await page.locator("#redact-preview").click();
  await expect(page.locator(".redact-item")).toHaveCount(2);
  await page.getByRole("button", { name: "Remove region 1" }).click();
  await expect(page.locator(".redact-mark")).toHaveCount(1);
  await expect(page.locator(".redact-item")).toHaveCount(0);
  await expect(page.locator("#redact-apply")).toBeDisabled();
});

test("a refused page offers to be turned into an image", async ({ page }) => {
  await openRedaction(page);
  await drag(page, 0, [0.6, 0.2], [0.8, 0.3]);
  await page.locator("#redact-preview").click();
  await expect(page.locator("#redact-apply")).toBeDisabled();
  const choice = page.locator("#redact-flatten");
  await expect(choice).toBeVisible();
  await choice.check();
  await page.locator("#redact-preview").click();
  await expect(page.locator("#redact-apply")).toBeEnabled();
  const plans = await calls(page, "redact_plan");
  expect(plans.at(-1)?.args.flattenRefused).toBe(true);
});

test("the same text elsewhere is offered as marks in one click", async ({ page }) => {
  await openRedaction(page);
  await drag(page, 0, [0.2, 0.02], [0.5, 0.08]);
  await page.locator("#redact-preview").click();
  const offer = page.locator("#redact-also");
  await expect(offer).toBeVisible();
  await expect(offer).toHaveText("Mark the same on page 1");
  await offer.click();
  await expect(page.locator(".redact-mark")).toHaveCount(2);
  await expect(page.locator("#redact-count")).toHaveText("2 regions marked");
  await expect(offer).toBeHidden();
  const plans = await calls(page, "redact_plan");
  expect(plans).toHaveLength(1);
});

test("redaction marks of another program are applied or removed only when chosen", async ({ page }) => {
  await openRedaction(page);
  await drag(page, 0, [0.02, 0.3], [0.12, 0.4]);
  await page.locator("#redact-preview").click();
  await expect(page.locator("#redact-apply")).toBeDisabled();
  await expect(page.locator("#redact-flatten")).toBeHidden();
  const choice = page.locator("#redact-foreign");
  await expect(choice).toBeVisible();
  await choice.selectOption("apply");
  await page.locator("#redact-preview").click();
  await expect(page.locator("#redact-apply")).toBeEnabled();
  const plans = await calls(page, "redact_plan");
  expect(plans[0].args.foreign).toBe("keep");
  expect(plans.at(-1)?.args.foreign).toBe("apply");
});
