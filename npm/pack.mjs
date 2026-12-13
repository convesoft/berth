import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
  chmodSync, copyFileSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { tmpdir } from "node:os";
import { dispatcher, native, output, root, tarball } from "./packages.mjs";

const platform = native.find(p => p.cpu.includes(process.arch) && p.os.includes(process.platform));
assert(platform, "Build on Linux x64 or arm64");
mkdirSync(output, { recursive: true });

function notices(dir) {
  const { packages } = JSON.parse(execFileSync("cargo", [
    "metadata", "--locked", "--offline", "--format-version", "1",
  ], { cwd: root }));
  const texts = [];
  for (const pkg of packages.filter(p => p.source)) {
    const folder = dirname(pkg.manifest_path);
    const files = readdirSync(folder).filter(f => /^(LICENSE|UNLICENSE|COPYING|NOTICE)/.test(f));
    assert(files.length, `Missing license for ${pkg.name}`);
    texts.push(`${pkg.name} ${pkg.version} (${pkg.license})`);
    for (const file of files.sort()) texts.push(readFileSync(join(folder, file), "utf8"));
  }
  const sysroot = execFileSync("rustc", ["--print", "sysroot"], { encoding: "utf8" }).trim();
  writeFileSync(join(dir, "THIRD-PARTY-LICENSES"), texts.join("\n"));
  copyFileSync(join(sysroot, "share/doc/rust/COPYRIGHT-library.html"), join(dir, "RUST-STD.html"));
  return ["THIRD-PARTY-LICENSES", "RUST-STD.html"];
}

function pack(pkg, executable, source) {
  const dir = mkdtempSync(join(tmpdir(), "berth-pack-"));
  try {
    const docs = ["LICENSE-MIT", "LICENSE-APACHE", "README.md"];
    for (const file of docs) copyFileSync(join(root, file), join(dir, file));
    writeFileSync(join(dir, "package.json"), JSON.stringify(pkg, null, 2) + "\n");
    if (pkg === platform) {
      mkdirSync(join(dir, "bin"));
      docs.push(...notices(dir));
    }
    copyFileSync(source, join(dir, executable));
    chmodSync(join(dir, executable), 0o755);
    const [result] = JSON.parse(execFileSync("npm", [
      "pack", "--json", "--ignore-scripts", "--pack-destination", output,
    ], { cwd: dir }));
    assert.equal(join(output, result.filename), tarball(pkg));
    assert.deepEqual(result.files.map(file => file.path).sort(), [...docs, "package.json", executable].sort());
    console.log(result.filename, result.integrity);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

pack(platform, "bin/berth", join(root, "target/release/berth"));
pack(dispatcher, "berth.cjs", join(root, "npm/berth.cjs"));
