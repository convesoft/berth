# Releasing Berth

Cargo.toml supplies the version for all three public npm packages. Use
`0.1.0-rc.1` on `next` for the first candidate. Stable versions such as
`0.1.0` go on `latest`.

- `@convesoft/berth` provides the Node.js 24+ launcher and pins both optional dependencies exactly.
- `@convesoft/berth-linux-x64-gnu` provides the x86-64 executable.
- `@convesoft/berth-linux-arm64-gnu` provides the ARM64 executable.

The Linux binaries target glibc 2.35 or later. Each native package includes
the dependency and Rust standard library notices. The launcher has no install
script. Running `npx -y @convesoft/berth@next install` copies the native binary
to `~/.local/bin/berth`. Run `npx -y @convesoft/berth@next sync` to refresh it.
Agent hooks call that copy directly, even if npm clears its cache.

## Before the first release

1. Make `convesoft/berth` public and create the GitHub Actions environment
   [release](https://github.com/convesoft/berth/settings/environments).
   Restrict deployments to `main` and require approval.
2. Reserve each name above with a public, empty `0.0.0` package using the npm
   dist-tag `bootstrap`. Check `npm view <name> dist-tags` for each one.
   npm also assigns `latest` to the initial `0.0.0` placeholder. Leave it there
   until the first stable release. Candidates update only `next`.
3. Configure an [npm trusted publisher](https://docs.npmjs.com/trusted-publishers/)
   on **each** package. Select GitHub Actions, owner `convesoft`, repository
   `berth`, workflow filename `release.yml`, environment `release`. Allow publishing.
   The workflow authenticates with OIDC and requests provenance. It needs no npm token.
   Publish successfully within two days of setup to validate the trust relationship
   for each package. Recreate expired configurations before retrying.

## Check the packages locally

From the repository root on either supported platform, use stable Rust and
Node.js 24+ with npm. This builds and tests the host package in a disposable home.

```sh
cargo build --release --locked
node npm/pack.mjs
node npm/smoke.mjs
```

The smoke test installs from local tarballs offline, checks arguments, input,
exit status and signal handling, installs and refreshes the native executable,
then deletes the npm tree and verifies the copy still works.

## Release from GitHub Actions

1. Update Cargo.toml, run `cargo check` to refresh Cargo.lock, and land both on
   `main`. Check that CI passes on x64 and ARM64.
2. Run [Release](https://github.com/convesoft/berth/actions/workflows/release.yml)
   on `main` with the matching channel. Leave **dry_run** enabled. This reruns CI
   on both architectures, compares the uncompressed launcher archives, checks registry state
   and runs `npm publish --dry-run`. Inspect the `verified` artifact.
3. Run Release again on the same commit with **dry_run** disabled. Check the
   commit before approving the environment. Both native
   packages publish before the launcher. Each publication checks the registry
   SHA-512 digest and all dist-tags. Only the chosen tag should change.
4. Both runners test a fresh install of the published version. After they pass,
   the workflow creates the GitHub release and tag `v<version>` on the tested
   commit, with the three npm tarballs and SHA256SUMS. Candidates are marked
   as prereleases.

For a partial failure, rerun failed jobs in the original workflow run to reuse
the verified tarballs. Existing npm versions must match the tarball digest and
have the expected tag. Investigate any tag drift before retrying. If the bytes
differ, bump the version and start a new release. If a Git tag already exists,
inspect the GitHub release before attempting a new dispatch.
