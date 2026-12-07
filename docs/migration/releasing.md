# Release the SDKs

Each SDK version comes from its package manifest. Update the manifest, lockfile as needed, and changelog for each SDK being released. Keep pending changes under `## [Unreleased]`. When cutting a release, use `## [X.Y.Z] - YYYY-MM-DD` with the UTC release date.

| SDK | Version source | Changelog | Git tag |
| --- | --- | --- | --- |
| Python | `python/pyproject.toml` | `python/CHANGELOG.md` | `kit/python/vX.Y.Z` |
| Rust | `rust/Cargo.toml` | `rust/CHANGELOG.md` | `kit/rust/vX.Y.Z` |
| TypeScript | `typescript/package.json` | `typescript/CHANGELOG.md` | `kit/typescript/vX.Y.Z` |

A run can use one tag or group several SDK tags on the same commit. A Python-only patch takes `{"python":"kit/python/v0.2.1"}` as the workflow input `tags`. A coordinated release passes all three tags in one object.

```json
{
  "python": "kit/python/v0.2.0",
  "rust": "kit/rust/v0.2.0",
  "typescript": "kit/typescript/v0.2.0"
}
```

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

The workflow still requires candidate downstream verification before it uploads, and the
candidate path installs local archives rather than registry packages, so it works before
the package exists publicly.

Leave the `apcore-surfaces` releases in place: existing lockfiles keep resolving, and the
npm package carries a deprecation notice that points at `apcore-kit`.

Run stable releases and release candidates in separate batches. Release candidate tags, npm versions, and Cargo versions use `X.Y.Z-rc.N`. Python uses `X.Y.ZrcN` in its manifest and distributions.

## Prepare and verify the selected SDKs

1. Run **Verify Kit release** on `main` with `tags` and `downstream_refs`. The downstream input maps each consumer to its full commit SHA. Select **Publish the selected distributions after candidate downstream tests** to upload through OIDC after `kit-candidate-receipt` is recorded. The workflow publishes stable npm versions under `candidate` and release candidates under `next`.
2. If a registry upload fails, rerun failed jobs. Matching files already on the registry are skipped. A checksum conflict stops publication and requires a new version to replace the conflicting bytes.
3. Refresh the selected downstream locks using the published versions. Run the workflow again with the same `tags`, the successful preparation run ID in `artifact_run_id`, and the downstream commits containing the refreshed locks. Select **Download and verify the published artifacts**. The workflow reuses the prepared archives, checks their public registry digests, installs the selected packages, and verifies stable downstream commits with unmodified locks.
4. For a stable release, select **Promote npm latest and deploy Pages after stable registry and downstream verification** in that second run. After it emits `kit-verified-receipt`, the workflow promotes npm `latest` if TypeScript was selected and triggers Pages when the verification run completes.

Configure one GitHub Actions Trusted Publisher per registry for `apcore-kit`. Use owner `apstack`, repository `apcore-kit`, and workflow filename `release.yml`. Set the environment to `pypi`, `crates-io`, or `npm` for the corresponding registry. The npm binding needs **Allow npm publish** and **Allow npm dist-tag**.

| SDK | Downstream repositories |
| --- | --- |
| Python | `django-apcore`, `fastapi-apcore`, `flask-apcore`, `pydantic-ai-apcore`, `flowvane`, and `workspace`. Include the workspace sibling commits for `apcore` and `mcp-embedded-ui-python`. |
| Rust | `axum-apcore` and `callpact`. |
| TypeScript | `hono-apcore`, `nestjs-apcore`, and `tiptap-apcore`. The workflow also checks their standalone demos. |

Use `callpact` and `flowvane` as the keys in `downstream_refs`. For the `mcp-embedded-ui-python` key, supply a commit from [the `mcp-embedded-ui` monorepo](https://github.com/apstack/mcp-embedded-ui) with Python version `0.5.1` or later. The workflow extracts its `python/` subtree into the workspace's `mcp-embedded-ui-python` sibling directory.

The Tiptap candidate commit must also update its `mcp-embedded-ui` patch from `0.5.1` to the resolved version (`0.5.2` for the first Kit release). Otherwise pnpm rejects the unused patch before it can test Kit.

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
