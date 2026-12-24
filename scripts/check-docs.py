"""Check local Markdown links and README delivery constraints without a network."""
import re
import subprocess
from pathlib import Path
from urllib.parse import unquote, urlsplit
from xml.etree import ElementTree

root = Path.cwd().resolve()
tracked = set(subprocess.check_output(["git", "ls-files"], text=True).splitlines())
tracked_dirs = {part for name in tracked for part in [str(p) for p in Path(name).parents if str(p) != "."]}
errors = []
for name in sorted(tracked):
    path = Path(name)
    if path.suffix == ".md":
        text = path.read_text(encoding="utf-8")
        prose = re.sub(r"^```.*?^```", "", text, flags=re.MULTILINE | re.DOTALL)
        links = re.findall(r'\]\((<[^>\n]+>|[^) ]+)|(?:href|src|srcset)="([^"]+)"|^\[[^]]+\]: (<[^>\n]+>|\S+)', prose, re.M)
        for parts in links:
            url = urlsplit("".join(parts).removeprefix("<").removesuffix(">"))
            if url.scheme or url.netloc or not url.path:
                continue
            try:
                target = (path.parent / unquote(url.path)).resolve().relative_to(root)
            except ValueError:
                errors.append(f"{name} links outside repository: {url.path}")
                continue
            posix = target.as_posix()
            if posix not in tracked and posix not in tracked_dirs:
                errors.append(f"{name} links to missing file {posix}")
    if name.startswith(".github/assets/") or name == ".github/social-preview.png":
        if path.stat().st_size >= 1_000_000:
            errors.append(f"{name} exceeds the 1 MB limit")
        if path.suffix == ".svg":
            ElementTree.parse(path)
            svg = path.read_text(encoding="utf-8")
            if "@keyframes" in svg and "prefers-reduced-motion" not in svg:
                errors.append(f"{name} lacks a reduced-motion rule")

readme = Path("README.md").read_text(encoding="utf-8")
if len(readme.splitlines()) > 250:
    errors.append("README exceeds 250 lines")
if Path("docker-compose.yml").read_text(encoding="utf-8").strip() not in readme:
    errors.append("README Compose example differs from docker-compose.yml")
# Dependabot raises the image only. A release must come from the compiler the tests ran with.
image = re.search(r"^FROM rust:(\d+\.\d+\.\d+)", Path("Dockerfile").read_text(encoding="utf-8"), re.M).group(1)
for path in [*sorted(Path(".github/workflows").glob("*.yml")), Path("CONTRIBUTING.md")]:
    pattern = r"(?:toolchain install |override set |cargo \+|Use Rust )(\d+\.\d+\.\d+)"
    for version in sorted(set(re.findall(pattern, path.read_text(encoding="utf-8"))) - {image}):
        errors.append(f"{path.as_posix()} uses Rust {version}, the Dockerfile {image}")
if errors:
    raise SystemExit("\n".join(errors))
