#!/usr/bin/env node
// Puts the tools that make an AppImage where the Tauri bundler looks for them, each one checked
// against the SHA-256 in linux-tools.lock.json before it is used. The bundler downloads a missing
// tool without any check; with the files in place it downloads nothing.
//
// The AppImage runtime (the program at the start of every AppImage) is not looked for by the
// bundler: appimagetool would download it. It is put in the same folder and named in the variable
// of its lock entry (LDAI_RUNTIME_FILE). In GitHub Actions the variable is written to $GITHUB_ENV,
// so that every later step of the job has it; elsewhere it is printed, to be exported.
//
//   node scripts/linux-tools.mjs [folder]     (default: the cache folder of Tauri, ~/.cache/tauri)
//   node scripts/linux-tools.mjs --check      (only compare what is online with the pins; writes nothing)
//   node scripts/linux-tools.mjs --check-appimage <file.AppImage>...
//                                             (each AppImage must start with the pinned runtime)

import { createHash } from "node:crypto";
import { appendFileSync, chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { isMain } from "./is-main.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

export const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

/** What to say when a tool is not the pinned file. A tool from a rolling release gets the likely reason and the way out. */
export function mismatchMessage(tool, got) {
  const plain = `Checksum mismatch for ${tool.file} (from ${tool.url}): expected ${tool.sha256}, got ${got}. It was not used.`;
  if (!tool.rolling) return plain;
  return (
    `${plain} ${tool.file} comes from a rolling release that its authors replace from time to time, so the file online is probably a newer build, ` +
    `not a damaged download. Nothing was built with it. Download the new file, read what changed, and if it is fine put its SHA-256 in scripts/linux-tools.lock.json. ` +
    `Do this before the release PR is merged: the Linux build runs last, after the macOS app is notarised, and a tag cannot take a new pin.`
  );
}

/** Throws unless `bytes` has exactly the pinned checksum. */
export function verify(bytes, tool) {
  if (!/^[0-9a-f]{64}$/.test(tool.sha256) || sha256(bytes) !== tool.sha256) {
    throw new Error(mismatchMessage(tool, sha256(bytes)));
  }
}

/**
 * Downloads every pinned tool and compares it with its pin, without writing anything. Gives one
 * sentence for each tool that differs or cannot be downloaded (an empty list means all is well).
 * Run before a release so that a replaced tool is found while there is time to look at it.
 */
export async function check(lock, fetchBytes) {
  const problems = [];
  for (const tool of lock.tools) {
    try {
      verify(await fetchBytes(tool.url), tool);
    } catch (error) {
      problems.push(error.message);
    }
  }
  return problems;
}

/** The folder where Tauri keeps its tools: $XDG_CACHE_HOME/tauri or ~/.cache/tauri. */
export function toolsFolder(env = process.env) {
  return join(env.XDG_CACHE_HOME || join(homedir(), ".cache"), "tauri");
}

/**
 * Makes sure every pinned tool is in `folder` with the pinned content. A file that is there but
 * differs is replaced (the bundler changes bytes of linuxdeploy after its first use), one that
 * cannot be verified after the download stops the run. `fetchBytes` is a parameter for tests.
 * Gives the variables that point at the tools with an `env` in the lock (name to path).
 */
export async function install(lock, folder, fetchBytes) {
  mkdirSync(folder, { recursive: true });
  const env = {};
  for (const tool of lock.tools) {
    const target = join(folder, tool.file);
    if (tool.env) env[tool.env] = target;
    if (existsSync(target)) {
      try {
        verify(readFileSync(target), tool);
        console.log(`${tool.file}: already there, checksum ok`);
        continue;
      } catch {
        // Not the pinned file (or changed by an earlier run): fetch it again.
      }
    }
    const bytes = await fetchBytes(tool.url);
    verify(bytes, tool);
    writeFileSync(target, bytes);
    chmodSync(target, 0o755);
    console.log(`${tool.file}: downloaded, checksum ok`);
  }
  return env;
}

/** The lock entry of the AppImage runtime: the tool that is passed in LDAI_RUNTIME_FILE. */
export function runtimeTool(lock) {
  const tool = lock.tools.find((t) => t.env === "LDAI_RUNTIME_FILE");
  if (!tool) throw new Error("scripts/linux-tools.lock.json has no AppImage runtime (a tool with env LDAI_RUNTIME_FILE).");
  return tool;
}

// The sections of the runtime that appimagetool fills in when it makes an AppImage: the MD5 digest
// of the image, the update information and the signature. Every other byte must stay as it is.
const FILLED_IN = new Set([".digest_md5", ".upd_info", ".sha256_sig", ".sig_key"]);

/** The byte ranges ([start, end)) of the named sections in a 64-bit little-endian ELF file. */
export function elfSections(bytes, names) {
  const bad = (why) => new Error(`The AppImage runtime is not a 64-bit little-endian ELF file (${why}).`);
  if (bytes.length < 64 || bytes.readUInt32BE(0) !== 0x7f454c46) throw bad("no ELF magic");
  if (bytes[4] !== 2 || bytes[5] !== 1) throw bad("class or byte order");
  const shoff = Number(bytes.readBigUInt64LE(0x28));
  const shentsize = bytes.readUInt16LE(0x3a);
  const shnum = bytes.readUInt16LE(0x3c);
  const shstrndx = bytes.readUInt16LE(0x3e);
  if (shentsize !== 64 || shoff + shnum * shentsize > bytes.length || shstrndx >= shnum) throw bad("section headers");
  const header = (i) => {
    const at = shoff + i * shentsize;
    return { name: bytes.readUInt32LE(at), type: bytes.readUInt32LE(at + 4), offset: Number(bytes.readBigUInt64LE(at + 0x18)), size: Number(bytes.readBigUInt64LE(at + 0x20)) };
  };
  const strings = header(shstrndx);
  const nameOf = (h) => {
    const start = strings.offset + h.name;
    const end = bytes.indexOf(0, start);
    return bytes.subarray(start, end < 0 ? start : end).toString("latin1");
  };
  const ranges = [];
  for (let i = 0; i < shnum; i++) {
    const h = header(i);
    // NOBITS sections (.bss) take no room in the file.
    if (h.type !== 8 && names.has(nameOf(h))) ranges.push([h.offset, h.offset + h.size]);
  }
  return ranges;
}

/**
 * Why `appimage` does not start with the pinned `runtime` (null when it does). The bytes are
 * compared over the full length of the runtime, except the sections that appimagetool fills in.
 */
export function runtimeMismatch(appimage, runtime, tool) {
  verify(runtime, tool);
  const skip = elfSections(runtime, FILLED_IN);
  if (appimage.length <= runtime.length) return `it is shorter than the runtime (${appimage.length} bytes)`;
  let differ = 0;
  let first = -1;
  for (let i = 0; i < runtime.length; i++) {
    if (appimage[i] === runtime[i] || skip.some(([s, e]) => i >= s && i < e)) continue;
    differ++;
    if (first < 0) first = i;
  }
  if (differ === 0) return null;
  return `${differ} of the first ${runtime.length} bytes differ from the pinned runtime ${tool.file} (the first at offset ${first}); it was made with another runtime`;
}

async function download(url) {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`Download failed: ${url}: ${response.status} ${response.statusText}`);
  return Buffer.from(await response.arrayBuffer());
}

if (isMain(import.meta.url)) {
  const lock = JSON.parse(readFileSync(join(root, "scripts", "linux-tools.lock.json"), "utf8"));
  if (process.argv[2] === "--check-appimage") {
    const tool = runtimeTool(lock);
    const files = process.argv.slice(3);
    let failed = files.length === 0;
    if (failed) console.error("::error title=AppImage runtime::No AppImage was given to check.");
    // The file the bundle step used (or the one in the folder of the tools); its checksum is checked.
    const runtimePath = process.env.LDAI_RUNTIME_FILE || join(toolsFolder(), tool.file);
    if (!existsSync(runtimePath)) {
      console.error(`::error title=AppImage runtime::${runtimePath} is not there: run node scripts/linux-tools.mjs first.`);
      process.exit(1);
    }
    const runtime = readFileSync(runtimePath);
    for (const file of files) {
      let problem;
      try {
        problem = runtimeMismatch(readFileSync(file), runtime, tool);
      } catch (error) {
        problem = error.message;
      }
      if (problem) {
        failed = true;
        console.error(`::error title=AppImage runtime::${file}: ${problem}.`);
      } else {
        console.log(`${file}: starts with the pinned runtime ${tool.file} (${tool.sha256})`);
      }
    }
    process.exit(failed ? 1 : 0);
  }
  if (process.argv[2] === "--check") {
    const problems = await check(lock, download);
    for (const p of problems) console.error(`::error title=AppImage tools::${p}`);
    if (problems.length) process.exit(1);
    console.log(`All ${lock.tools.length} AppImage tools are the pinned files.`);
    process.exit(0);
  }
  install(lock, process.argv[2] ?? toolsFolder(), download)
    .then((env) => {
      for (const [name, path] of Object.entries(env)) {
        if (process.env.GITHUB_ENV) {
          appendFileSync(process.env.GITHUB_ENV, `${name}=${path}\n`);
          console.log(`${name}=${path} (set for the later steps of this job)`);
        } else {
          console.log(`Before bundling, run: export ${name}=${path}`);
        }
      }
    })
    .catch((error) => {
      console.error(`::error title=AppImage tools::${error.message}`);
      process.exit(1);
    });
}
