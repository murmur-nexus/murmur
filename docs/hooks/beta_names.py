"""Fail the build when a page enables or disables a beta feature mur does not have.

Every `mur beta enable <word>` and `mur beta disable <word>` in a page's source
must name a row of KNOWN_BETA_FEATURES or GRADUATED_BETA_FEATURES in
crates/murmur-cli/src/beta.rs, the tables `mur beta` itself checks names against:
a former beta feature's name is accepted there too. A renamed or misspelled
feature in the docs is a command that fails for whoever copies it.

Skipped, so a page may write them freely:

- a placeholder, a word starting with `<` (`mur beta enable <name>`);
- a position where no word follows (`mur beta enable` in a code span);
- a deliberately refused name: one inside a fenced code block that also shows
  mur's own refusal, `'<word>' is not a beta feature of mur`.

The names are read from the source, not from a built `mur`, so the check needs no
build. A missing beta.rs, a missing table, or a table holding no names raises, so
the check can never pass by finding nothing to check against. Every offence on
every page is reported at once, and `mkdocs build --strict` fails.
"""

from __future__ import annotations

import re
from pathlib import Path

BETA_RS = "crates/murmur-cli/src/beta.rs"

# The table's body: from `static KNOWN_BETA_FEATURES … = &[` to the `];` that ends it,
# alone on its line. Field declarations of the BetaFeature struct above it are outside.
TABLE = re.compile(r"static\s+KNOWN_BETA_FEATURES\b[^=]*=\s*&\[(.*?)^\];", re.DOTALL | re.MULTILINE)
# The former beta features, which `mur beta enable` and `disable` still accept. The table may
# be absent or empty.
GRADUATED = re.compile(r"static\s+GRADUATED_BETA_FEATURES\b[^=]*=\s*&\[(.*?)\];", re.DOTALL)
NAME = re.compile(r'\bname:\s*"([^"]+)"')

# A `<` starts a placeholder; a name is letters, digits, `_` and `-`. Anything else after
# the spaces, a backtick or a slash, means no word follows.
USE = re.compile(r"\bmur beta (enable|disable) +(<|[A-Za-z0-9_-]+)")
FENCE = re.compile(r"^\s*(`{3,}|~{3,})")

_names: list[str] = []


def _repo_root(config) -> Path:
    return Path(config["config_file_path"]).resolve().parent.parent


def _load_names(root: Path) -> list[str]:
    path = root / BETA_RS
    try:
        source = path.read_text(encoding="utf-8")
    except OSError as error:
        raise RuntimeError(f"beta_names hook: cannot read {BETA_RS}: {error}") from error
    table = TABLE.search(source)
    if table is None:
        raise RuntimeError(f"beta_names hook: {BETA_RS} has no `static KNOWN_BETA_FEATURES … = &[ … ];` table")
    names = NAME.findall(table.group(1))
    if not names:
        raise RuntimeError(f"beta_names hook: KNOWN_BETA_FEATURES in {BETA_RS} holds no beta feature names")
    graduated = GRADUATED.search(source)
    if graduated is not None:
        names += NAME.findall(graduated.group(1))
    return names


def _fenced_blocks(lines: list[str]) -> list[tuple[int, int]]:
    """The (first, last) line indexes of every fenced code block, fences included. An
    unclosed fence runs to the end of the page, as Markdown renders it."""
    blocks = []
    opened = None
    for index, line in enumerate(lines):
        fence = FENCE.match(line)
        if fence is None:
            continue
        marker = fence.group(1)
        if opened is None:
            opened = (index, marker)
        elif marker[0] == opened[1][0] and len(marker) >= len(opened[1]) and not line.strip()[len(marker):].strip():
            blocks.append((opened[0], index))
            opened = None
    if opened is not None:
        blocks.append((opened[0], len(lines) - 1))
    return blocks


def _offences(text: str, names: list[str]) -> list[tuple[int, str]]:
    lines = text.splitlines()
    blocks = _fenced_blocks(lines)
    found = []
    for index, line in enumerate(lines):
        for use in USE.finditer(line):
            word = use.group(2)
            if word == "<" or word in names:
                continue
            refusal = f"'{word}' is not a beta feature of mur"
            refused = any(
                first <= index <= last and refusal in "\n".join(lines[first : last + 1])
                for first, last in blocks
            )
            if not refused:
                found.append((index + 1, word))
    return found


def on_config(config):
    _names.clear()
    _names.extend(_load_names(_repo_root(config)))
    return config


def on_files(files, config):
    root = _repo_root(config)
    known = ", ".join(_names)
    report = []
    for file in files:
        if not file.is_documentation_page():
            continue
        path = Path(file.abs_src_path)
        try:
            shown = path.resolve().relative_to(root)
        except ValueError:
            shown = path
        for line, word in _offences(path.read_text(encoding="utf-8"), _names):
            report.append(f"  {shown}:{line}: '{word}' is not a beta feature; the known names are {known} ({BETA_RS})")
    if report:
        raise RuntimeError(
            "beta_names hook: pages name beta features that do not exist:\n" + "\n".join(report)
        )
    return files
