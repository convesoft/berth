import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { appendFileSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { dispatcher, native, tarball, version } from "./packages.mjs";

const platform = native.find(p => p.cpu.includes(process.arch) && p.os.includes(process.platform));
assert(platform, "Run this test on Linux x64 or arm64");
const dir = mkdtempSync(join(tmpdir(), "berth-smoke-"));
const env = {
  HOME: dir, TMPDIR: dir, PATH: `${dir}/.local/bin:${process.env.PATH}`,
  BERTH_CONFIG: join(dir, "config.toml"), BERTH_RUNTIME_DIR: join(dir, "runtime"),
  npm_config_cache: join(dir, "cache"),
};
const options = { cwd: dir, env, encoding: "utf8" };
const cli = join(dir, "node_modules/.bin/berth");
const copy = join(dir, ".local/bin/berth");
const invoke = (...args) => execFileSync(cli, args, options);
const integration = ["--no-codex", "--no-antigravity"];

try {
  writeFileSync(env.BERTH_CONFIG, `slice = "berthtest${process.pid}"\n`);
  writeFileSync(join(dir, "package.json"), '{"private":true}');
  const source = process.argv[2] === "--registry"
    ? [`${dispatcher.name}@${version}`]
    : ["--offline", tarball(platform), tarball(dispatcher)];
  execFileSync("npm", [
    "install", "--no-save", "--ignore-scripts", "--no-audit", "--no-fund", ...source,
  ], options);
  assert.equal(invoke("--version"), `berth ${version}\n`);

  const bypass = { ...options, env: { ...env, BERTH_BYPASS: "1" } };
  const args = spawnSync(cli, ["sh", "-c", 'cat; printf "%s" "$1"; exit 42', "_", "a b"], {
    ...bypass, input: "stdin ",
  });
  assert.equal(args.stdout, "stdin a b");
  assert.equal(args.status, 42);
  assert.equal(spawnSync(cli, ["sh", "-c", "kill -TERM $$"], bypass).signal, "SIGTERM");

  invoke("install", ...integration);
  const bytes = readFileSync(join(dir, "node_modules", platform.name, "bin/berth"));
  assert.deepEqual(readFileSync(copy), bytes);
  const settings = readFileSync(join(dir, ".claude/settings.json"), "utf8");
  assert(settings.includes(`${copy} hook claude`));
  appendFileSync(copy, "old build");
  invoke("sync", ...integration);
  assert.deepEqual(readFileSync(copy), bytes);

  // The downloaded packages can disappear from the npx cache at any time.
  rmSync(join(dir, "node_modules"), { recursive: true });
  assert.equal(execFileSync(copy, ["--version"], options), `berth ${version}\n`);
  execFileSync(copy, ["uninstall", ...integration], options);
  assert(!existsSync(copy));
  console.log(`Verified ${dispatcher.name}@${version} with ${platform.name}`);
} finally {
  rmSync(dir, { recursive: true, force: true });
}
