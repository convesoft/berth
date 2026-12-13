import { execFileSync } from "node:child_process";
import { resolve } from "node:path";

export const root = resolve(import.meta.dirname, "..");
export const output = resolve(root, "target/npm");
const { packages } = JSON.parse(execFileSync("cargo", [
  "metadata", "--locked", "--no-deps", "--format-version", "1",
], { cwd: root }));
const { name, version, description, license } = packages[0];
export { version };
if (name !== "berth" || !/^\d+\.\d+\.\d+(-rc\.[1-9]\d*)?$/.test(version)) {
  throw new Error("Expected berth X.Y.Z or X.Y.Z-rc.N in Cargo.toml");
}

const common = {
  version, description, license,
  repository: { type: "git", url: "git+https://github.com/convesoft/berth.git" },
};
export const native = ["x64", "arm64"].map(cpu => ({
  ...common, name: `@convesoft/berth-linux-${cpu}-gnu`,
  os: ["linux"], cpu: [cpu], libc: ["glibc"],
}));
export const dispatcher = {
  ...common, name: "@convesoft/berth", bin: { berth: "berth.cjs" },
  engines: { node: ">=24" },
  optionalDependencies: Object.fromEntries(native.map(pkg => [pkg.name, version])),
};
export function tarball(pkg) {
  return resolve(output, `${pkg.name.slice(1).replace("/", "-")}-${version}.tgz`);
}
