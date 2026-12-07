#!/usr/bin/env bash
set -euo pipefail

language=${1:?language}
project=${2:?project}
consumers=${3:?absolute path to extracted consumers}
mode=${4:-candidate}
expected_version=${5:-}
root=$(cd "$(dirname "$0")/.." && pwd)

if [[ "$mode" != candidate && "$mode" != registry ]]; then
    echo "Unknown consumer check mode: $mode" >&2
    exit 2
fi

version=$(python3 "$root/scripts/release.py" version "$language")
if [[ -n "$expected_version" && "$version" != "$expected_version" ]]; then
    echo "Expected $language $expected_version, found $version in the checked-out SDK" >&2
    exit 2
fi
cd "$consumers/$project"

if [[ "$project" == workspace ]]; then
    surfaces=../apcore-kit
    mkdir -p "$kit/python"
    cp "$root/python/"{pyproject.toml,hatch_build.py,README.md,LICENSE,CHANGELOG.md} "$kit/python"
    cp -R "$root/python/src" "$kit/python"
    cp -R "$root/assets" "$kit"
    if [[ "$mode" == candidate ]]; then
        if [[ "$version" == *-rc.* ]]; then
            for member in fastapi-apcore flask-apcore django-apcore pydantic-ai-apcore; do
                python3 "$root/scripts/release.py" allow-prerelease "../$member/pyproject.toml" "$version"
            done
        fi
        uv lock --python 3.12
    fi
    uv sync --locked --all-packages --all-extras --python 3.12
    uv run --no-sync python - "${version/-rc./rc}" <<'PY'
from importlib.metadata import version
from sys import argv

from apcore_kit import a2a, cli, mcp, toolkit

assert version("apcore-kit") == argv[1]
PY
    exit
fi

configure_npm_candidate() {
    CANDIDATE="$root/dist/apcore-kit-$version.tgz" SDK_VERSION="$version" node --input-type=module <<'JS'
import { readFileSync, writeFileSync } from 'node:fs';
const manifest = JSON.parse(readFileSync('package.json', 'utf8'));
const groups = ['dependencies', 'devDependencies'].filter(group => manifest[group]?.['apcore-kit']);
if (groups.length === 0) throw new Error('Consumer must declare apcore-kit');
for (const group of groups) {
  manifest[group]['apcore-kit'] = 'file:' + process.env.CANDIDATE;
}
if (process.env.SDK_VERSION.includes('-rc.') && manifest.peerDependencies?.['apcore-kit']) {
  manifest.peerDependencies['apcore-kit'] = process.env.SDK_VERSION;
}
writeFileSync('package.json', JSON.stringify(manifest, null, 2) + '\n');
JS
}

install_npm_consumer() {
    if [[ "$mode" == candidate ]]; then
        configure_npm_candidate
        pnpm install --no-frozen-lockfile
    else
        pnpm install --frozen-lockfile
    fi
    SDK_VERSION="$version" node --input-type=module <<'JS'
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
const manifest = new URL('../../package.json', import.meta.resolve('apcore-kit'));
assert.equal(JSON.parse(readFileSync(manifest, 'utf8')).version, process.env.SDK_VERSION);
JS
}

case "$language" in
    python)
        python_version=${version/-rc./rc}
        set --
        if [[ "$project" == flowvane ]]; then
            set -- apdev==0.2.3 setuptools setuptools-scm wheel
        fi
        if [[ "$mode" == registry && -f uv.lock ]]; then
            uv sync --locked --all-extras --python 3.12
            python=.venv/bin/python
        else
            uv venv --python 3.12 .candidate-venv
            python=.candidate-venv/bin/python
            package="apcore-kit==$python_version"
            if [[ "$mode" == candidate ]]; then
                wheels=("$root/dist/apcore_kit-$python_version-"*.whl)
                if [[ ${#wheels[@]} != 1 || ! -f "${wheels[0]}" ]]; then
                    echo "Expected one candidate wheel for Python $version" >&2
                    exit 2
                fi
                package=${wheels[0]}
                if [[ "$version" == *-rc.* ]]; then
                    python3 "$root/scripts/release.py" allow-prerelease pyproject.toml "$version"
                fi
            fi
            uv pip install --python "$python" "$package" -e '.[all,dev]' "$@"
        fi
        uv pip check --python "$python"
        "$python" -c 'from importlib.metadata import version; import sys; assert version("apcore-kit") == sys.argv[1]' "$python_version"
        "$python" -m pytest -q --tb=short
        ;;
    typescript)
        install_npm_consumer
        pnpm build
        pnpm typecheck
        pnpm test
        if [[ "$project" == hono-apcore ]]; then
            pnpm check:edge
        fi
        find examples -name node_modules -prune -o -name pnpm-lock.yaml -print |
            while IFS= read -r lockfile; do
                (
                    cd "$(dirname "$lockfile")"
                    install_npm_consumer
                    pnpm build
                )
            done
        ;;
    rust)
        cargo_flags=(--all-features)
        if [[ "$mode" == candidate ]]; then
            tar -xf "$root/dist/apcore-kit-$version.crate" -C "$consumers"
            cargo_config=(--config "patch.crates-io.apcore-kit.path='$consumers/apcore-kit-$version'")
            if [[ "$version" == *-rc.* ]]; then
                python3 "$root/scripts/release.py" allow-prerelease Cargo.toml "$version"
            fi
            cargo generate-lockfile "${cargo_config[@]}"
            cargo_flags+=(--locked "${cargo_config[@]}")
        elif [[ -f Cargo.lock ]]; then
            cargo_flags+=(--locked)
        fi
        cargo check --all-targets "${cargo_flags[@]}"
        cargo tree -i "apcore-kit@$version" "${cargo_flags[@]}" > /dev/null
        cargo test "${cargo_flags[@]}"
        ;;
    *)
        echo "Unknown downstream language: $language" >&2
        exit 2
        ;;
esac
