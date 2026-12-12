# Release the SDKs

Each SDK version comes from its package manifest. Update the manifest, lockfile as needed, and changelog for each SDK being released. Keep pending changes under `## [Unreleased]`. When cutting a release, use `## [X.Y.Z] - YYYY-MM-DD` with the UTC release date.

| SDK | Version source | Changelog | Git tag |
| --- | --- | --- | --- |
| Python | `python/pyproject.toml` | `python/CHANGELOG.md` | `kit/python/vX.Y.Z` |
| Rust | `rust/Cargo.toml` | `rust/CHANGELOG.md` | `kit/rust/vX.Y.Z` |
| TypeScript | `typescript/package.json` | `typescript/CHANGELOG.md` | `kit/typescript/vX.Y.Z` |

The workflow reads versions from the selected SDK manifests. Do not enter version
numbers or create tags manually. For a Python-only patch, select `python`; for a
coordinated release, select `all`. An existing tag must point to the same release
commit; the workflow never moves tags.

## First release under the new name

`apcore-kit` is a new package on all three registries, so the OIDC bindings that point at
`apcore-surfaces` do not apply. Do this once, before the first `0.2.0` run:

1. **npm** — create a trusted publisher for `apcore-kit` with owner `apstack`, repository
   `apcore-kit`, workflow `release.yml`, and the `npm` environment. npm binds the
   configuration only when the first publish succeeds: validate it within two days or the
   configuration expires. Keep **Allow npm publish** and **Allow npm dist-tag** enabled,
   because the workflow stages candidates under `candidate` and then promotes `latest`.
2. **PyPI** — create a *pending* trusted publisher for the `apcore-kit` project, which
   creates the project on its first OIDC upload. Confirm the PyPI project name in the
   pending-publisher form: it is fixed by that first upload.
3. **crates.io** — trusted publishing is configured per existing crate. If the crates.io UI
   does not yet offer a pending configuration for a crate that has never been published,
   publish `0.2.0` once with a short-lived token, add the trusted publisher for
   `apstack/apcore-kit` + `release.yml`, then rely on OIDC for `0.2.1` and later. Do not
   leave the token configured.

The workflow requires package verification before it uploads. Candidate checks install
local archives rather than registry packages, so they work before the package exists
publicly.

Leave the `apcore-surfaces` releases in place: existing lockfiles keep resolving, and the
npm package carries a deprecation notice that points at `apcore-kit`.

Run stable releases and release candidates in separate batches. Release candidate tags, npm versions, and Cargo versions use `X.Y.Z-rc.N`. Python uses `X.Y.ZrcN` in its manifest and distributions.

## Coordinated 0.35 / 0.3 release order

The Core and Kit candidates are published in this order:

1. `apcore-macros 0.35.0-rc.0` (required by the Rust Core crate).
2. `apcore 0.35.0-rc.0` in Python, TypeScript, and Rust.
3. `apcore-kit 0.3.0-rc.0` in Python, TypeScript, and Rust.

Do not publish Kit from a lockfile that still resolves Core by local path. After
Core is public, refresh the Kit locks from the registry before the Kit release:

```bash
# Kit Python
cd python && uv lock --upgrade-package apcore

# Kit Rust
cd rust && cargo update -p apcore
```

The Kit release workflow verifies that `python/uv.lock` pins the published Core
distribution with hashes and that `rust/Cargo.lock` pins the published crate with
the public registry source and checksum. A path-patched lock fails those checks.

After Kit is public, refresh the host locks:

```bash
# FlowVane
uv lock --upgrade-package apcore --upgrade-package apcore-kit

# CallPact
cargo update -p apcore -p apcore-kit
```

Then rerun the host suites and the clean-install candidate gates. Host lockfiles
must point at the registry artifacts, not the local worktrees.

## Publish the selected SDKs

1. Merge the version and changelog changes after CI passes. Merging does not publish packages.
2. Run **Verify Kit release** on `main`, choose the SDKs, and leave `mode` set to `publish`. Leave `artifact_run_id` blank for a new release. The workflow builds the archives, installs them and smoke-tests their commands, pushes the release tags, and uploads through OIDC.
3. The same run verifies the public digests and installs the published packages. For stable releases it promotes npm from `candidate` to `latest` if TypeScript was selected and requests the release Pages deployment. Release candidates use npm `next` and skip stable promotion and Pages.

### Preview or recover a release

- Choose `prepare` to build and verify archives without pushing tags or uploading. To publish those exact archives later, choose `publish` and supply its `artifact_run_id`. When a run ID is supplied, its manifest determines the SDKs, versions, and source commit.
- If an upload fails, rerun failed jobs or start a new `publish` run with the original `artifact_run_id` if its `candidate-receipt` job passed. Existing public archives with matching digests are skipped. A conflicting digest requires a new version, not a re-upload.
- If uploads succeeded but public verification or promotion failed, rerun failed jobs or choose `verify` with the original preparation or publication run ID. `verify` does not create tags or upload. A delayed registry response can be retried without rebuilding or publishing again.

Configure one GitHub Actions Trusted Publisher per registry for `apcore-kit`. Use owner `apstack`, repository `apcore-kit`, and workflow filename `release.yml`. Set the environment to `pypi`, `crates-io`, or `npm` for the corresponding registry. The npm binding needs **Allow npm publish** and **Allow npm dist-tag**.

Downstream compatibility checks belong in the consuming projects' CI. The Kit release workflow does not need consumer commits, lockfile changes, or private repository access.

## Deploy the documentation

The Pages workflow deploys documentation changes from `main` and responds to completed release verification runs that request deployment. To retry a release deployment manually, use its stable verification run ID as `release_run_id` in the Pages workflow. Later deployments carry forward the other versions from the last successful Pages deployment. The deployment record preserves those versions after Actions artifacts expire. Before that record exists, Pages uses retained receipts for any SDK still missing from the version record, so the first `apcore-kit` deployment needs a completed verification run for each language. Use `previous_release_run_ids` to select specific retained receipts.

Before the first cutover, run `scripts/check-legacy-recovery.sh python`, `scripts/check-legacy-recovery.sh rust`, and `scripts/check-legacy-recovery.sh typescript`. These checks install the last standalone releases into temporary prefixes and exercise their command or import entry points.

To roll back a consumer, recreate its previous environment using the old package names and lockfile.

## Package the Rust SDK

`rust/` contains the Cargo project and lockfile. Prepare the crate from the repository root with the canonical Explorer and conformance fixtures copied into a temporary project directory:

```bash
staged_rust=$(mktemp -d)
export SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
python3 scripts/stage-rust-release.py "$staged_rust"
cargo +1.88.0 package --manifest-path "$staged_rust/Cargo.toml" --locked --all-features
```

On Windows, run the equivalent from the repository root in PowerShell. Staging copies the files; neither Bash nor symlink support is required.

```powershell
$stagedRust = Join-Path ([System.IO.Path]::GetTempPath()) "kit-rust-$([guid]::NewGuid())"
$env:SOURCE_DATE_EPOCH = git log -1 --format=%ct
python scripts/stage-rust-release.py $stagedRust
if ($LASTEXITCODE -ne 0) { throw 'Rust release staging failed' }
cargo +1.88.0 package --manifest-path (Join-Path $stagedRust 'Cargo.toml') --locked --all-features
```

The crate is written to `target/package/` under the staging directory unless `CARGO_TARGET_DIR` is set. When publishing to crates.io, prepare the same staging directory from the tagged commit with the same timestamp, then replace `package` with `publish` in the Cargo command.
