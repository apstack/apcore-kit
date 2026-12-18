#!/usr/bin/env bash
set -euo pipefail

output=${1:?usage: build-site.sh OUTPUT_DIRECTORY}
mkdir -p "$output"
output=$(cd "$output" && pwd)
repo=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo"
python3 scripts/gen_agent_assets.py --check
mkdocs build --strict --site-dir "$output"

python3 - "$output" "${KIT_PAGES_RELEASE:-}" <<'PY'
import json
import re
import sys
import tomllib
from html import escape
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import urlsplit

sys.path.insert(0, 'scripts')
from release import SDK_REGISTRIES, STABLE_VERSION_PATTERN, git, source_version

output = Path(sys.argv[1])
if sys.argv[2]:
    release = json.loads(sys.argv[2])
    versions = release['versions']
    selected = release['selected_versions']
    if versions.keys() != SDK_REGISTRIES.keys() or any(
        not re.fullmatch(STABLE_VERSION_PATTERN, version) for version in versions.values()
    ):
        raise ValueError('The published site requires stable versions verified for all SDKs')
    if release['commit'] != git('rev-parse', 'HEAD') or not selected or any(
        versions.get(sdk) != version or source_version(sdk) != version for sdk, version in selected.items()
    ):
        raise ValueError('The primary receipt does not match the documentation source checkout')
    version_label = 'Verified SDK releases'
else:
    versions = {sdk: source_version(sdk) for sdk in SDK_REGISTRIES}
    version_label = 'SDK source versions'

project = tomllib.loads(Path('python/pyproject.toml').read_text())['project']
core_requirement = re.compile(r'apcore\s*([<>=!~].+)')
core = next((match[1] for spec in project['dependencies'] if (match := core_requirement.fullmatch(spec))), None)
if core is None:
    raise ValueError('Expected a versioned apcore dependency in python/pyproject.toml')
index = output / 'index.html'
html = index.read_text()
fields = [(f'data-sdk-version="{sdk}"', version) for sdk, version in versions.items()]
fields.extend([('data-sdk-version-label', version_label), ('data-core-target', core)])
for attribute, value in fields:
    html, count = re.subn(rf'({attribute}>)[^<]+', lambda match: match[1] + escape(value), html)
    if count != 1:
        raise ValueError(f'Missing version field {attribute}')
index.write_text(html)
not_found = (output / '404.html').read_bytes()

for component in ('toolkit', 'mcp', 'a2a', 'cli'):
    root = Path('docs', component)
    pages = sorted(page for page in root.rglob('*.md') if 'history' not in page.relative_to(root).parts)
    blocks = [f'# APCore Kit {component.upper()} documentation']
    for page in pages:
        relative = page.relative_to(root).with_suffix('')
        url = f'https://apcore-kit.apstack.org/{component}/'
        if relative.name != 'index':
            url += relative.as_posix() + '/'
        elif relative.parent != Path('.'):
            url += relative.parent.as_posix() + '/'
        blocks.append(f'Source: {url}\n\n{page.read_text().strip()}')
    (output / component / 'llms-full.txt').write_text('\n\n'.join(blocks) + '\n')
    (output / component / '404.html').write_bytes(not_found)

class Links(HTMLParser):
    def handle_starttag(self, _tag, attrs):
        for name, value in attrs:
            if name not in ('href', 'src') or not value:
                continue
            url = urlsplit(value)
            if url.scheme or url.netloc or not url.path:
                continue
            target = output / url.path.lstrip('/')
            if not target.is_file() and not (target / 'index.html').is_file():
                raise ValueError(f'Broken documentation home link: {value}')

Links().feed(html)
PY
