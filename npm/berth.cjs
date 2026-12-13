#!/usr/bin/env node
const { accessSync, constants } = require("node:fs");
const { optionalDependencies, version } = require("./package.json");

function fail(message) {
  console.error(`berth: ${message}`);
  process.exit(1);
}

const name = `@convesoft/berth-${process.platform}-${process.arch}-gnu`;
if (!optionalDependencies[name]) fail("requires Linux on x64 or arm64");
if (typeof process.execve !== "function") fail("requires Node.js 24 or later");

const glibc = process.report.getReport().header.glibcVersionRuntime ?? "0.0";
const versionMatch = /^(\d+)\.(\d+)/.exec(glibc);
if (!versionMatch || Number(versionMatch[1]) < 2 ||
    (Number(versionMatch[1]) === 2 && Number(versionMatch[2]) < 35)) {
  fail("requires glibc 2.35 or later");
}

let binary;
try {
  if (require(`${name}/package.json`).version !== version) {
    fail(`wrong version of ${name}, expected ${version}`);
  }
  binary = require.resolve(`${name}/bin/berth`);
  accessSync(binary, constants.X_OK);
} catch {
  fail(`cannot run ${name}@${version}, reinstall with optional dependencies enabled`);
}

// Keep the caller's PID, process group, terminal and signal delivery.
try {
  process.execve(binary, [binary, ...process.argv.slice(2)]);
} catch (error) {
  fail(error.message);
}
