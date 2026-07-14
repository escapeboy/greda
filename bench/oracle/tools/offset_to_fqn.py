r"""Map a byte offset inside a PHP source file to the fully-qualified symbol
whose declaration begins at/around that offset.

phpactor's goto_definition returns the offset of the START of a declaration
statement (e.g. the `protected` / `public` / `function` keyword). We recover:
  - the enclosing namespace (nearest `namespace X;` before the offset)
  - the enclosing class/interface/trait/enum (nearest such decl before offset)
  - the method/function name (first `function <name>` at/after the offset)
Result: `Namespace\Class::method`  or  `Namespace\func`  or None.

Pure lexical scan -- no intelephense, no phpactor reflection involved here; this
is only the mechanical offset->name lookup on top of phpactor's resolution.
"""
import re

_NS = re.compile(r"(?m)^\s*namespace\s+([A-Za-z0-9_\\]+)\s*;")
# Real declarations start a line (after optional modifiers); this avoids the
# phrase "class name" inside doc comments matching as a class declaration.
_CLASSLIKE = re.compile(r"(?m)^[ \t]*(?:(?:abstract|final|readonly)\s+)*(class|interface|trait|enum)\s+([A-Za-z0-9_]+)")
_FUNC = re.compile(r"function\s+&?\s*([A-Za-z0-9_]+)\s*\(")


def resolve(source: str, offset: int) -> tuple[str | None, str | None]:
    """Return (fqn, kind) where kind in {class,interface,trait,enum,function}."""
    if offset < 0 or offset > len(source):
        return None, None
    before = source[:offset]

    ns_matches = list(_NS.finditer(before))
    namespace = ns_matches[-1].group(1) if ns_matches else None

    # nearest class-like declaration before the offset
    cls_matches = list(_CLASSLIKE.finditer(before))
    classname = cls_matches[-1].group(2) if cls_matches else None
    classkind = cls_matches[-1].group(1) if cls_matches else None

    # method/function name: search at/after the offset (declaration start)
    fwd = source[offset:offset + 400]
    fm = _FUNC.search(fwd)
    if not fm:
        back = source[max(0, offset - 60):offset + 60]
        fm2 = _FUNC.search(back)
        if not fm2:
            return None, None
        method = fm2.group(1)
    else:
        method = fm.group(1)

    prefix = (namespace + "\\") if namespace else ""
    if classname:
        return f"{prefix}{classname}::{method}", classkind
    return f"{prefix}{method}", "function"
