import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { check, elfSections, install, mismatchMessage, runtimeMismatch, runtimeTool, sha256, toolsFolder, verify } from "./linux-tools.mjs";

const dirs = [];
afterEach(() => dirs.splice(0).forEach((d) => rmSync(d, { recursive: true, force: true })));
const folder = () => {
  const d = mkdtempSync(join(tmpdir(), "tools-"));
  dirs.push(d);
  return d;
};

const good = Buffer.from("the pinned tool");
const lock = { tools: [{ file: "tool.AppImage", url: "https://example.com/tool", sha256: sha256(good) }] };

describe("linux tools", () => {
  it("are used only when the checksum is the pinned one", () => {
    expect(() => verify(good, lock.tools[0])).not.toThrow();
    expect(() => verify(Buffer.from("something else"), lock.tools[0])).toThrow(/Checksum mismatch/);
    expect(() => verify(good, { ...lock.tools[0], sha256: "abc" })).toThrow();
  });

  it("are downloaded, checked and written, and a download that does not match is never written", async () => {
    const dir = folder();
    await install(lock, dir, async () => good);
    expect(readFileSync(join(dir, "tool.AppImage"))).toEqual(good);
    const other = folder();
    await expect(install(lock, other, async () => Buffer.from("replaced upstream"))).rejects.toThrow(/Checksum mismatch/);
    expect(() => readFileSync(join(other, "tool.AppImage"))).toThrow();
  });

  it("are left alone when they are there and right, and replaced when they are there and wrong", async () => {
    const dir = folder();
    writeFileSync(join(dir, "tool.AppImage"), good);
    let fetched = 0;
    await install(lock, dir, async () => (fetched++, good));
    expect(fetched).toBe(0);
    writeFileSync(join(dir, "tool.AppImage"), "changed by something");
    await install(lock, dir, async () => (fetched++, good));
    expect(fetched).toBe(1);
    expect(readFileSync(join(dir, "tool.AppImage"))).toEqual(good);
  });

  it("say why, and what to do, when a tool from a rolling release is not the pinned file", () => {
    const rolling = { ...lock.tools[0], rolling: true };
    const text = mismatchMessage(rolling, sha256(Buffer.from("newer")));
    expect(text).toContain("Checksum mismatch for tool.AppImage");
    expect(text).toContain("rolling release");
    expect(text).toContain("scripts/linux-tools.lock.json");
    expect(text).toContain("before the release PR is merged");
    expect(() => verify(Buffer.from("newer"), rolling)).toThrow(/rolling release/);
    // A tool with a fixed address gets the plain message.
    expect(mismatchMessage(lock.tools[0], "0".repeat(64))).not.toContain("rolling");
  });

  it("are compared online without writing anything, and every difference is listed", async () => {
    const two = {
      tools: [
        lock.tools[0],
        { file: "other.AppImage", url: "https://example.com/other", sha256: sha256(good), rolling: true },
        { file: "gone.AppImage", url: "https://example.com/gone", sha256: sha256(good) },
      ],
    };
    const answers = { "https://example.com/tool": good, "https://example.com/other": Buffer.from("replaced") };
    const problems = await check(two, async (url) => {
      if (!(url in answers)) throw new Error(`Download failed: ${url}: 404 Not Found`);
      return answers[url];
    });
    expect(problems).toHaveLength(2);
    expect(problems[0]).toContain("other.AppImage");
    expect(problems[0]).toContain("rolling release");
    expect(problems[1]).toContain("404");
    expect(await check(lock, async () => good)).toEqual([]);
  });

  it("give the path of a tool that is passed in a variable, and nothing for the others", async () => {
    const dir = folder();
    const withRuntime = { tools: [lock.tools[0], { file: "runtime-x86_64", url: "https://example.com/runtime", sha256: sha256(good), env: "LDAI_RUNTIME_FILE" }] };
    expect(await install(withRuntime, dir, async () => good)).toEqual({ LDAI_RUNTIME_FILE: join(dir, "runtime-x86_64") });
    expect(await install(lock, dir, async () => good)).toEqual({});
    expect(runtimeTool(withRuntime).file).toBe("runtime-x86_64");
    expect(() => runtimeTool(lock)).toThrow(/no AppImage runtime/);
  });

  it("go into the cache folder of Tauri", () => {
    expect(toolsFolder({ XDG_CACHE_HOME: "/c" })).toBe(join("/c", "tauri"));
  });

  it("the lock names the three files the bundler looks for and the AppImage runtime, with full checksums", () => {
    const real = JSON.parse(readFileSync(new URL("./linux-tools.lock.json", import.meta.url), "utf8"));
    expect(real.tools.map((t) => t.file)).toEqual(["AppRun-x86_64", "linuxdeploy-07333c6-x86_64.AppImage", "linuxdeploy-plugin-appimage.AppImage", "runtime-x86_64"]);
    // The runtime is handed to the plugin by its path (the plugin turns LDAI_RUNTIME_FILE into
    // --runtime-file); without it appimagetool downloads the runtime from "continuous", unchecked.
    const runtime = runtimeTool(real);
    expect(runtime.url).toMatch(/^https:\/\/github\.com\/AppImage\/type2-runtime\/releases\/download\/[0-9]{8}\/runtime-x86_64$/);
    expect(real.tools.filter((t) => t.env).map((t) => t.env)).toEqual(["LDAI_RUNTIME_FILE"]);
    // No tool comes from a release that upstream replaces ("continuous"); each one is a versioned asset.
    expect(real.tools.filter((t) => t.rolling || t.url.includes("/releases/download/continuous/"))).toEqual([]);
    for (const t of real.tools) {
      expect(t.sha256).toMatch(/^[0-9a-f]{64}$/);
      expect(t.url.startsWith("https://github.com/")).toBe(true);
    }
  });
});

// A small 64-bit ELF file with the sections that appimagetool fills in, like the real runtime.
function fakeRuntime(sections) {
  const names = ["", ".shstrtab", ...sections.map((s) => s.name)];
  const strtab = Buffer.from(names.join("\0") + "\0", "latin1");
  const nameAt = (i) => names.slice(0, i).reduce((n, s) => n + s.length + 1, 0);
  let offset = 64;
  const body = [];
  const placed = sections.map((s) => {
    const at = offset;
    body.push(Buffer.alloc(s.size, s.fill ?? 0x90));
    offset += s.size;
    return { ...s, at };
  });
  const strAt = offset;
  body.push(strtab);
  offset += strtab.length;
  const shoff = offset;
  const headers = Buffer.alloc(64 * names.length);
  const put = (i, nameOff, type, at, size) => {
    headers.writeUInt32LE(nameOff, i * 64);
    headers.writeUInt32LE(type, i * 64 + 4);
    headers.writeBigUInt64LE(BigInt(at), i * 64 + 0x18);
    headers.writeBigUInt64LE(BigInt(size), i * 64 + 0x20);
  };
  put(1, nameAt(1), 3, strAt, strtab.length);
  placed.forEach((s, j) => put(j + 2, nameAt(j + 2), s.type ?? 1, s.at, s.size));
  const elf = Buffer.alloc(64);
  elf.writeUInt32BE(0x7f454c46, 0);
  elf[4] = 2;
  elf[5] = 1;
  elf.writeBigUInt64LE(BigInt(shoff), 0x28);
  elf.writeUInt16LE(64, 0x3a);
  elf.writeUInt16LE(names.length, 0x3c);
  elf.writeUInt16LE(1, 0x3e);
  return { bytes: Buffer.concat([elf, ...body, headers]), placed };
}

describe("the AppImage runtime", () => {
  const { bytes: runtime, placed } = fakeRuntime([
    { name: ".text", size: 64 },
    { name: ".digest_md5", size: 16, fill: 0 },
    { name: ".upd_info", size: 32, fill: 0 },
    { name: ".sha256_sig", size: 32, fill: 0 },
    { name: ".sig_key", size: 32, fill: 0 },
    { name: ".bss", size: 4096, type: 8 },
  ]);
  const tool = { file: "runtime-x86_64", url: "https://example.com/runtime", sha256: sha256(runtime), env: "LDAI_RUNTIME_FILE" };
  const image = Buffer.from("hsqs the squashfs image");
  const section = (name) => placed.find((s) => s.name === name);

  it("finds the sections that appimagetool fills in, and none that take no room in the file", () => {
    const ranges = elfSections(runtime, new Set([".upd_info", ".bss"]));
    expect(ranges).toEqual([[section(".upd_info").at, section(".upd_info").at + 32]]);
    expect(() => elfSections(Buffer.from("#!/bin/sh\n".padEnd(80)), new Set())).toThrow(/not a 64-bit/);
  });

  it("is accepted at the start of an AppImage, also with the digest, update information and signature filled in", () => {
    expect(runtimeMismatch(Buffer.concat([runtime, image]), runtime, tool)).toBeNull();
    const filled = Buffer.concat([runtime, image]);
    for (const name of [".digest_md5", ".upd_info", ".sha256_sig", ".sig_key"]) filled.fill(0x41, section(name).at, section(name).at + 8);
    expect(runtimeMismatch(filled, runtime, tool)).toBeNull();
  });

  it("is refused when any other byte differs, or when the AppImage is too short", () => {
    const other = Buffer.concat([runtime, image]);
    other[section(".text").at + 3] ^= 1;
    expect(runtimeMismatch(other, runtime, tool)).toMatch(/1 of the first \d+ bytes differ from the pinned runtime runtime-x86_64 \(the first at offset \d+\)/);
    // An ELF header that says something else is a different runtime too.
    const header = Buffer.concat([runtime, image]);
    header[8] ^= 1;
    expect(runtimeMismatch(header, runtime, tool)).toContain("offset 8");
    expect(runtimeMismatch(runtime, runtime, tool)).toContain("shorter than the runtime");
  });

  it("is compared only with the pinned file", () => {
    const changed = Buffer.from(runtime);
    changed[70] ^= 1;
    expect(() => runtimeMismatch(Buffer.concat([changed, image]), changed, tool)).toThrow(/Checksum mismatch/);
  });

  it("is checked after every bundle step that makes an AppImage", () => {
    // A workflow that fetches the AppImage tools to bundle must also check what it made: the
    // check is what notices a runtime that was downloaded because LDAI_RUNTIME_FILE was lost.
    const dir = new URL("../.github/workflows/", import.meta.url);
    const bundling = readdirSync(dir)
      .filter((n) => n.endsWith(".yml"))
      .map((n) => [n, readFileSync(new URL(n, dir), "utf8")])
      .filter(([, text]) => /node scripts\/linux-tools\.mjs\s*$/m.test(text));
    expect(bundling.map(([n]) => n).sort()).toEqual(["ci.yml", "release-please.yml", "update-e2e.yml"]);
    for (const [name, text] of bundling) {
      const fetched = text.search(/node scripts\/linux-tools\.mjs\s*$/m);
      const checked = text.indexOf("node scripts/linux-tools.mjs --check-appimage ");
      expect(checked, name).toBeGreaterThan(fetched);
    }
  });
});
