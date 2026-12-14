#!/usr/bin/env node
/**
 * Cross-platform version synchronizer for TrackA releases.
 *
 * Usage:
 *   npm run release:bump -- 0.5.5
 *   npm run release:bump -- v0.5.5 --tests 144
 *   npm run release:bump -- --check
 */

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(__dirname, "..");

const SEMVER_RE = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;

function readText(relPath) {
  return fs.readFileSync(path.join(repoRoot, relPath), "utf8");
}

function writeText(relPath, content) {
  fs.writeFileSync(path.join(repoRoot, relPath), content, "utf8");
}

function extractCargoWorkspaceVersion(text) {
  const match = text.match(/(\[workspace\.package\][\s\S]*?\r?\nversion\s*=\s*")([^"]+)(")/);
  if (!match) {
    throw new Error("Could not locate [workspace.package] version in Cargo.toml");
  }
  return match[2];
}

function readManifestVersions() {
  const cargo = extractCargoWorkspaceVersion(readText("Cargo.toml"));
  const pkg = JSON.parse(readText("package.json")).version;
  const tauri = JSON.parse(readText("src-tauri/tauri.conf.json")).version;
  return { cargo, pkg, tauri };
}

function updateJsonVersion(relPath, nextVersion) {
  const raw = readText(relPath);
  const replaced = raw.replace(/("version"\s*:\s*")([^"]+)(")/, `$1${nextVersion}$3`);
  if (replaced === raw) {
    const parsed = JSON.parse(raw);
    if (parsed.version !== nextVersion) {
      throw new Error(`Failed to update version in ${relPath}`);
    }
    return false;
  }
  writeText(relPath, replaced);
  return true;
}

function updateCargoVersion(nextVersion) {
  const relPath = "Cargo.toml";
  const raw = readText(relPath);
  const replaced = raw.replace(
    /(\[workspace\.package\][\s\S]*?\r?\nversion\s*=\s*")([^"]+)(")/,
    `$1${nextVersion}$3`,
  );
  if (replaced === raw) {
    if (extractCargoWorkspaceVersion(raw) !== nextVersion) {
      throw new Error("Failed to update [workspace.package] version in Cargo.toml");
    }
    return false;
  }
  writeText(relPath, replaced);
  return true;
}

function updateReadme(relPath, nextVersion, testCount) {
  const abs = path.join(repoRoot, relPath);
  if (!fs.existsSync(abs)) return false;
  const raw = readText(relPath);
  let next = raw
    .replace(/(badge\/release-v)\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(-)/g, `$1${nextVersion}$2`)
    .replace(
      /(alt="(?:Release|发布版本|リリース) v)\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(")/g,
      `$1${nextVersion}$2`,
    );

  if (testCount !== null) {
    next = next
      .replace(/(badge\/tests-)\d+(%20passing)/g, `$1${testCount}$2`)
      .replace(/(alt=")\d+( workspace tests passing")/g, `$1${testCount}$2`)
      .replace(/(alt=")\d+( 项工作区测试通过")/g, `$1${testCount}$2`)
      .replace(/(alt=")\d+( テスト通過")/g, `$1${testCount}$2`);
  }

  if (next === raw) return false;
  writeText(relPath, next);
  return true;
}

function main() {
  const args = process.argv.slice(2);
  if (args.length === 0 || args.includes("-h") || args.includes("--help")) {
    console.log("Usage:");
    console.log("  npm run release:bump -- <X.Y.Z> [--tests <N>]");
    console.log("  npm run release:bump -- --check");
    process.exit(0);
  }

  if (args.includes("--check")) {
    const { cargo, pkg, tauri } = readManifestVersions();
    const ok = cargo === pkg && pkg === tauri;
    console.log(`Cargo.toml: ${cargo}`);
    console.log(`package.json: ${pkg}`);
    console.log(`src-tauri/tauri.conf.json: ${tauri}`);
    if (!ok) {
      console.error("ERROR: Version mismatch across manifests.");
      process.exit(1);
    }
    console.log("OK: All manifests match.");
    return;
  }

  let rawVersion = null;
  let testCount = null;

  for (let i = 0; i < args.length; i += 1) {
    const a = args[i];
    if (a === "--tests") {
      const val = args[i + 1];
      if (!val || !/^\d+$/.test(val) || Number(val) <= 0) {
        console.error(`ERROR: Invalid --tests count: ${val ?? "(missing)"}`);
        process.exit(1);
      }
      testCount = Number(val);
      i += 1;
    } else if (!a.startsWith("-") && rawVersion === null) {
      rawVersion = a;
    } else {
      console.error(`ERROR: Unknown argument: ${a}`);
      process.exit(1);
    }
  }

  if (!rawVersion) {
    console.error("ERROR: Missing target version (e.g. 0.5.5).");
    process.exit(1);
  }

  const nextVersion = rawVersion.trim().replace(/^[vV]/, "");
  if (!SEMVER_RE.test(nextVersion)) {
    console.error(`ERROR: Invalid SemVer "${rawVersion}". Expected X.Y.Z or X.Y.Z-rc.1.`);
    process.exit(1);
  }

  const changed = [];
  if (updateCargoVersion(nextVersion)) changed.push("Cargo.toml");
  if (updateJsonVersion("package.json", nextVersion)) changed.push("package.json");
  if (updateJsonVersion("src-tauri/tauri.conf.json", nextVersion)) {
    changed.push("src-tauri/tauri.conf.json");
  }
  for (const doc of ["README.md", "README.zh-CN.md", "README.ja.md"]) {
    if (updateReadme(doc, nextVersion, testCount)) changed.push(doc);
  }

  const verified = readManifestVersions();
  if (verified.cargo !== nextVersion || verified.pkg !== nextVersion || verified.tauri !== nextVersion) {
    console.error("ERROR: Post-update manifest verification failed.", verified);
    process.exit(1);
  }

  console.log(`Synced TrackA version to ${nextVersion}` + (testCount !== null ? ` (tests badge: ${testCount})` : ""));
  if (changed.length > 0) {
    console.log("Updated files:");
    for (const f of changed) {
      console.log(`  - ${f}`);
    }
  } else {
    console.log("All target files were already up to date.");
  }

  console.log("");
  console.log("Next release commands:");
  console.log(`  git add -A && git commit -m "release(v${nextVersion}): ..."`);
  console.log(`  git tag v${nextVersion}`);
  console.log(`  git push origin main v${nextVersion}`);
}

main();
