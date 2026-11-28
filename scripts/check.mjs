#!/usr/bin/env node
/**
 * Check that the project still builds, and say where the time went.
 *
 *   node scripts/check.mjs           # frontend typecheck + build, then cargo check
 *   node scripts/check.mjs --test    # also run the Rust test suite
 *   node scripts/check.mjs --vr      # include the vr feature
 *
 * The inline version was a chain of `cd`, `npm run build`, `cargo check` and
 * `Select-String` with pipes between them, which made a failure easy to miss in
 * the noise and hid which step was slow.
 */
import { execFileSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const argv = process.argv.slice(2);
const withTests = argv.includes("--test");
const features = argv.includes("--vr") ? ["--features", "vr"] : [];

const npm = process.platform === "win32" ? "npm" : "npm";
const cargo = process.platform === "win32" ? "cargo.exe" : "cargo";

function step(name, command, args, cwd, useShell = false) {
  const started = Date.now();
  process.stdout.write(`${name}... `);
  try {
    const output = execFileSync(command, args, {
      cwd,
      encoding: "utf8",
      // npm on Windows is a .cmd shim, which cannot be spawned without a shell.
      shell: useShell,
      stdio: ["ignore", "pipe", "pipe"],
    });
    console.log(`ok (${((Date.now() - started) / 1000).toFixed(1)}s)`);
    return { ok: true, output };
  } catch (error) {
    console.log(`FAILED (${((Date.now() - started) / 1000).toFixed(1)}s)`);
    // Print the useful tail rather than the whole log.
    const text = `${error.stdout ?? ""}${error.stderr ?? ""}`.trim();
    console.error(text.split("\n").slice(-40).join("\n"));
    return { ok: false };
  }
}

const results = [];
results.push(step("frontend build", npm, ["run", "build"], root, true));
results.push(step("cargo check", cargo, ["check", ...features], join(root, "src-tauri")));
if (withTests) {
  results.push(step("cargo test", cargo, ["test", ...features, "--lib"], join(root, "src-tauri")));
}

const failed = results.filter((result) => !result.ok).length;
console.log(`\n${results.length - failed}/${results.length} steps passed`);
process.exit(failed ? 1 : 0);
