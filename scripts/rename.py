"""Renames winit to windo in the contents of files. Run by `rename.sh`.

Usage: rename.py <crates, as `core|x11|...`> <files ...>
"""

import re
import sys

CRATES = sys.argv[1]

UPSTREAM = r"""
    (?:github|raw\.githubusercontent)\.com/rust-windowing/winit\b[^\s)>"]*
    | rust-windowing\.github\.io/winit\b[^\s)>"]*
    | The\ winit\ contributors
"""

RUST_TOKEN = re.compile(
    r"""
    (?P<comment> //[^\n]* | /\*.*?\*/ )
    | (?P<string> \br(?P<hashes>\#*)".*?"(?P=hashes) | "(?:[^"\\]|\\.)*" )
    | (?P<char> '(?:[^'\\\n]|\\[^\n])' )
    | (?P<code> (?:(?!//|/\*|"|'|\br\#*").)+ | . )
    """,
    re.DOTALL | re.VERBOSE,
)


def sub_except_upstream(pattern, replacement, s):
    return re.sub(
        rf"(?P<upstream>{UPSTREAM}) | {pattern}",
        lambda m: m["upstream"] or m.expand(replacement),
        s,
        flags=re.VERBOSE,
    )


def code(s):
    """Paths to crates, which are the only thing to rename in code."""
    return re.sub(rf"\bwinit(?=::|_(?:{CRATES})\b)", "windo", s)


def text(s):
    s = sub_except_upstream(r"rust-windowing/winit\b", "DioxusLabs/windo", s)
    s = code(s)
    s = re.sub(r"\bwinits\b", "windo's", s)
    return sub_except_upstream(r"\b(?P<w>[Ww])init\b", r"\g<w>indo", s)


def string(s):
    """Strings also have names like `WinitView` (Objective-C classes) and `--__winit_safe_area`."""
    return sub_except_upstream(r"(?P<w>[Ww])init", r"\g<w>indo", text(s))


def rust_token(m):
    if m["comment"]:
        return text(m["comment"])
    if m["string"]:
        return string(m["string"])
    return m["char"] or code(m["code"])


def rename(path, s):
    if path.endswith(".rs"):
        return RUST_TOKEN.sub(rust_token, s)
    if path == "CHANGELOG.md":
        # Only the links to our changelog, not past releases.
        return re.sub(r"^\[[^\]]+\]: .*$", lambda m: text(m[0]), s, flags=re.MULTILINE)
    # These point to our own repository.
    s = s.replace(
        'repository = "https://github.com/rust-windowing/winit"',
        'repository = "https://github.com/DioxusLabs/windo"',
    )
    s = s.replace(
        "rust-windowing/winit/blob/master/FEATURES.md", "DioxusLabs/windo/blob/main/FEATURES.md"
    )
    return text(s)


for path in sys.argv[2:]:
    with open(path, encoding="utf-8", newline="") as f:
        old = f.read()
    new = rename(path, old)
    if new != old:
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write(new)
