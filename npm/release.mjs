import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";
import { dispatcher, native, tarball, version } from "./packages.mjs";

const mode = process.argv[2];
const tag = process.env.DIST_TAG;
assert(["dry-run", "publish"].includes(mode));
assert.equal(tag, version.includes("-") ? "next" : "latest", `Check the dist-tag for ${version}`);
if (mode === "publish") {
  assert.equal(process.env.GITHUB_REPOSITORY, "convesoft/berth");
  assert.equal(process.env.GITHUB_REF, "refs/heads/main");
  assert.equal(process.env.GITHUB_EVENT_NAME, "workflow_dispatch");
}

async function metadata(pkg) {
  const url = `https://registry.npmjs.org/${pkg.name.replace("/", "%2f")}`;
  const response = await fetch(url, { signal: AbortSignal.timeout(30000) });
  if (!response.ok) throw new Error(`${url}: HTTP ${response.status}`);
  const data = await response.json();
  assert.equal(data.name, pkg.name);
  return data;
}

// Inspect all packages before publishing any. A retry can only reuse the same bytes.
const archives = [];
for (const pkg of [...native, dispatcher]) {
  const file = tarball(pkg);
  const manifest = JSON.parse(execFileSync("tar", ["-xOf", file, "package/package.json"]));
  assert.deepEqual(manifest, pkg);
  const integrity = "sha512-" + createHash("sha512").update(readFileSync(file)).digest("base64");
  const data = await metadata(pkg);
  const previous = data.versions[version];
  if (previous) {
    assert.equal(previous.dist.integrity, integrity, `${pkg.name}@${version} already differs`);
    assert.equal(data["dist-tags"][tag], version,
      `${pkg.name}@${version} exists without the expected ${tag} tag. Check registry propagation and tags before retrying.`);
  }
  const tags = { ...data["dist-tags"], [tag]: version };
  assert.equal(tags.bootstrap, "0.0.0", `Bootstrap ${pkg.name} before releasing`);
  archives.push({ pkg, file, integrity, tags, previous });
}

for (const { pkg, file, integrity, tags, previous } of archives) {
  if (!previous) {
    const flag = mode === "publish" ? "--provenance" : "--dry-run";
    execFileSync("npm", ["publish", file, "--ignore-scripts", "--access", "public", "--tag", tag, flag], {
      stdio: "inherit",
    });
  } else {
    console.log(`Already published ${pkg.name}@${version} with matching integrity`);
  }
  if (mode === "dry-run") continue;

  // Publishing the dispatcher before a native package propagates can silently omit it.
  for (let attempt = 1; ; attempt++) {
    const data = await metadata(pkg);
    const published = data.versions[version];
    if (published) {
      assert.equal(published.dist.integrity, integrity);
      if (data["dist-tags"][tag] === version) {
        assert.deepEqual(data["dist-tags"], tags);
        break;
      }
    }
    if (attempt === 60) throw new Error(`Timed out verifying ${pkg.name}@${version} on ${tag}`);
    await sleep(5000);
  }
}
