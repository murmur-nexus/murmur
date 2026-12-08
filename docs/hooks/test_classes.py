"""Generate the class × kind counts table on contributing/test-classes.md at build time.

The page carries a marker comment; this hook replaces it with the table
`python3 -I scripts/test-classes.py list --counts` prints, built by the same
`counts_table` from the committed list (.config/test-classes.tsv), so the page
cannot drift from the list on the same commit.

The script's filename has a hyphen, so it is loaded by path rather than imported.
A missing or repeated marker, a missing or malformed list, or a script that will
not load raises, so `mkdocs build --strict` fails instead of publishing an empty
or stale table.
"""

from __future__ import annotations

import importlib.util
from pathlib import Path

PAGE = "contributing/test-classes.md"
MARKER = "<!-- test-classes:counts -->"
SCRIPT = "scripts/test-classes.py"
LIST = ".config/test-classes.tsv"


def _repo_root(config) -> Path:
    return Path(config["config_file_path"]).resolve().parent.parent


def _load_tool(root: Path):
    path = root / SCRIPT
    spec = importlib.util.spec_from_file_location("test_classes_tool", path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"test_classes hook: cannot load {path}")
    tool = importlib.util.module_from_spec(spec)
    try:
        spec.loader.exec_module(tool)
    except OSError as error:
        raise RuntimeError(f"test_classes hook: cannot load {path}: {error}") from error
    return tool


def _table(root: Path) -> str:
    tool = _load_tool(root)
    try:
        rows = tool.read_tsv(root / LIST)
    except (tool.Unusable, OSError) as error:
        raise RuntimeError(f"test_classes hook: {error}") from error
    return tool.counts_table(tool.counts(rows.values()))


def on_page_markdown(markdown, page, config, files):
    if page.file.src_uri != PAGE:
        return markdown
    found = markdown.count(MARKER)
    if found != 1:
        raise RuntimeError(f"test_classes hook: {PAGE} has {found} {MARKER} markers; it needs exactly one")
    return markdown.replace(MARKER, _table(_repo_root(config)))
