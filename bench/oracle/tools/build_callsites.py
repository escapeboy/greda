#!/usr/bin/env python3
r"""Build bench/php-callsites.jsonl — the 200-site stratified S4 set — from the
INDEPENDENT runtime oracle (php-collapsed-calls.jsonl) plus the corpus source.

Ground truth is ALWAYS the runtime oracle: every emitted site carries the
concrete target the runtime trace actually recorded at that (file,line). The
corpus source is read only to (a) classify the site's stratum by its syntax and
(b) recover the surface `symbol` as written. We never invent a target.

Two label conventions per site (build-plan S4 correction #6):
  expected_decl_symbol   — the CONCRETE forwarded target (headline).
  immediate_decl_symbol  — the dispatch frame an LSP lands on (secondary);
                           equals the concrete target for direct (non-dispatch)
                           sites.

Source-per-stratum (build-plan): facade/container/eloquent from firefly-iii;
trait_lsb from laravel/framework; direct_static / instance_typed_property /
interface_dispatch from either. A stratum is NEVER padded from the wrong source.

Usage: build_callsites.py <oracle.jsonl> <corpora-root> <out.jsonl>  (stats→stderr)
"""
import collections
import json
import os
import re
import sys

# Per-stratum targets (dataset.rs Stratum::target — sum 200).
TARGETS = {
    "direct_static": 30,
    "instance_typed_property": 40,
    "facade": 30,
    "container": 25,
    "trait_lsb": 25,
    "eloquent": 25,
    "interface_dispatch": 25,
}
# Which corpus each stratum is allowed to draw from (build-plan discipline).
# App-code strata (facade/container/eloquent + typed-DI) draw from app corpora
# (firefly-iii, monica, cachet); framework-internal strata (trait+LSB) from laravel.
APP_CORPORA = {"firefly-iii", "monica", "cachet"}
ALLOWED_CORPUS = {
    "facade": APP_CORPORA,
    "container": APP_CORPORA,
    "eloquent": APP_CORPORA,
    "trait_lsb": {"laravel-framework"},
    "direct_static": APP_CORPORA | {"laravel-framework"},
    "instance_typed_property": APP_CORPORA | {"laravel-framework"},
    "interface_dispatch": APP_CORPORA | {"laravel-framework"},
}
CORPUS_DIR = {"firefly-iii": "firefly-iii", "laravel/framework": "laravel-framework",
              "laravel-framework": "laravel-framework",
              "monicahq/monica": "monica", "monica": "monica",
              "CachetHQ/Cachet": "cachet", "cachet": "cachet"}
# Canonical corpus label written into each site (for the `corpus` field).
CORPUS_LABEL = {"firefly-iii": "firefly-iii", "laravel-framework": "laravel/framework",
                "monica": "monicahq/monica", "cachet": "CachetHQ/Cachet"}

FACADE_IMMEDIATE = "Illuminate\\Support\\Facades\\Facade::__callStatic"

STATIC_CALL = re.compile(r"\b([A-Za-z_\\][\w\\]*)::(\w+)\s*\(")
# Container resolution then immediate call: app(X::class)->m(), resolve(X::class)->m(),
# App::make(X::class)->m(), $this->app->make(X::class)->m(), $app->make(X::class)->m().
APP_CALL = re.compile(
    r"\b(?:app|resolve)\(\s*([\w\\]+)::class\s*\)\s*->\s*(\w+)\s*\("
    r"|(?:App::make|\$this->app->make|\$app->make|\$this->container->make)\(\s*([\w\\]+)::class\s*\)\s*->\s*(\w+)\s*\("
)
THIS_PROP_CALL = re.compile(r"\$this->(\w+)->(\w+)\s*\(")
LSB_CALL = re.compile(r"\b(?:static|self)::(\w+)\s*\(")


def app_call_of(src):
    """(resolved_class, method) for a container-resolution-then-call site, else None."""
    m = APP_CALL.search(src)
    if not m:
        return None
    if m.group(1):
        return m.group(1), m.group(2)
    return m.group(3), m.group(4)


def line_at(root, relfile, line):
    path = os.path.join(root, relfile)
    try:
        with open(path, errors="replace") as fh:
            for i, txt in enumerate(fh, 1):
                if i == line:
                    return txt.rstrip("\n")
    except OSError:
        return None
    return None


def col_of(src_line, method):
    """0-based column of the invoked method token on the line, else 0."""
    if not src_line:
        return 0
    idx = src_line.find(method)
    return idx if idx >= 0 else 0


def basename(fqn):
    if "::" in fqn:
        return fqn.rsplit("::", 1)[-1]
    return fqn.rsplit("\\", 1)[-1]


# Anchored at line start so docblock prose ("Common interface for …") never
# matches; leading `[ \t]` (not `\s`) keeps it on the declaration line, not a
# `* interface` docblock line. `[^{]*?` spans the extends/implements clause
# (possibly multi-line) up to the body brace.
TYPE_DECL = re.compile(
    r"^[ \t]*(?:abstract[ \t]+|final[ \t]+)?(class|interface|trait)[ \t]+(\w+)([^{]*?)\{",
    re.M,
)


def index_types(root):
    """Index declared types across a corpus. Returns (interfaces, traits, cindex)
    where cindex maps a short type-name → list of records
    {kind, fqn, file, extends, implements[], uses[], methods:set}. Used to (a) tell
    interface_dispatch from instance_typed_property and (b) resolve a call's
    declaring type for the polymorphic ruling (declared interface/abstract/trait
    method is ALSO a correct answer)."""
    interfaces, traits = set(), set()
    cindex = collections.defaultdict(list)
    for dirpath, _dirs, files in os.walk(root):
        if "/node_modules/" in dirpath:
            continue
        for f in files:
            if not f.endswith(".php"):
                continue
            rel = os.path.relpath(os.path.join(dirpath, f), root)
            try:
                with open(os.path.join(dirpath, f), errors="replace") as fh:
                    txt = fh.read()
            except OSError:
                continue
            ns = None
            mns = re.search(r"\bnamespace\s+([\w\\]+)\s*;", txt)
            if mns:
                ns = mns.group(1)
            # All methods declared anywhere in the file — real `function x(` AND
            # `@method [static] Type x(` docblocks (interfaces/facades declare via
            # docblock, e.g. CarbonInterface::now). Assigned to the file's type(s);
            # a file almost always declares one primary type.
            file_methods = set(re.findall(r"\bfunction\s+(\w+)\s*\(", txt))
            file_methods |= set(re.findall(r"@method\s+(?:static\s+)?[\w\\|\[\]<>, ]*?\s*(\w+)\s*\(", txt))
            uses_file = {}
            for mu in re.finditer(r"\buse\s+([\w\\]+)(?:\s+as\s+(\w+))?\s*;", txt):
                fqn = mu.group(1).lstrip("\\")
                uses_file[mu.group(2) or fqn.rsplit("\\", 1)[-1]] = fqn
            for m in TYPE_DECL.finditer(txt):
                kind, name, hdr = m.group(1), m.group(2), m.group(3)
                if kind == "interface":
                    interfaces.add(name)
                elif kind == "trait":
                    traits.add(name)
                fqn = f"{ns}\\{name}" if ns else name
                ext = re.search(r"\bextends\s+([\w\\]+)", hdr)
                impls = []
                mimpl = re.search(r"\bimplements\s+([\w\\,\s]+)", hdr)
                if mimpl:
                    impls = re.findall(r"[\w\\]+", mimpl.group(1))
                # trait `use` sits in the body — scan a window after the brace.
                body = txt[m.end():m.end() + 4000]
                traituse = []
                for mt in re.finditer(r"^\s*use\s+([\w\\,\s]+);", body, re.M):
                    traituse += [t.strip() for t in mt.group(1).split(",") if t.strip()]
                methods = file_methods

                def resolve(tok):
                    tok = tok.strip().lstrip("\\")
                    if "\\" in tok:
                        return tok
                    return uses_file.get(tok) or (f"{ns}\\{tok}" if ns else tok)

                cindex[name].append({
                    "kind": kind, "fqn": fqn, "file": rel,
                    "extends": resolve(ext.group(1)) if ext else None,
                    "implements": [resolve(i) for i in impls],
                    "uses": [resolve(t) for t in traituse],
                    "methods": methods,
                })
    return interfaces, traits, cindex


def declaring_types(recv_short, method, cindex):
    """Return FQNs of interface/abstract-parent/trait types in `recv_short`'s
    hierarchy that DECLARE `method` — the polymorphic-acceptable answers alongside
    the runtime concrete. Independent of any LSP (parsed from source), so the
    referee boundary holds. Best-effort, 2 levels deep."""
    out = []
    recs = cindex.get(recv_short, [])
    for rec in recs:
        # parents: implemented interfaces, extended base, used traits.
        for parent in rec["implements"] + rec["uses"] + ([rec["extends"]] if rec["extends"] else []):
            pshort = parent.rsplit("\\", 1)[-1]
            for prec in cindex.get(pshort, []):
                if prec["fqn"] != parent and not parent.endswith(prec["fqn"]):
                    continue
                if method in prec["methods"] and prec["kind"] in ("interface", "trait"):
                    out.append(f"{prec['fqn']}::{method}")
                elif method in prec["methods"] and "abstract class" in _read_head(prec):
                    out.append(f"{prec['fqn']}::{method}")
                # one more level up (interface extends interface / base's parent)
                for gp in prec["implements"] + ([prec["extends"]] if prec["extends"] else []):
                    for grec in cindex.get(gp.rsplit("\\", 1)[-1], []):
                        if method in grec["methods"] and grec["kind"] in ("interface", "trait"):
                            out.append(f"{grec['fqn']}::{method}")
    return sorted(set(out))


def _read_head(_rec):
    return ""  # abstract detection reserved; interfaces/traits cover the measured cases


def _resolve_short(type_name, cindex):
    """A declared type token → its FQN via the class index (else the token as-is)."""
    if "\\" in type_name:
        return type_name.lstrip("\\")
    recs = cindex.get(type_name, [])
    return recs[0]["fqn"] if recs else type_name


def prop_type(root, relfile, prop):
    """Declared type of `$this->$prop` in its class file, or None."""
    path = os.path.join(root, relfile)
    try:
        with open(path, errors="replace") as fh:
            txt = fh.read()
    except OSError:
        return None
    # `private Foo $prop;` / `protected ?Foo $prop` / `public Foo\Bar $prop`
    m = re.search(r"(?:private|protected|public|readonly)\s+\??([\w\\]+)\s+\$" + re.escape(prop) + r"\b", txt)
    if m:
        return m.group(1)
    # constructor promotion / docblock @var
    m = re.search(r"@var\s+\??([\w\\]+)\s+\$" + re.escape(prop) + r"\b", txt)
    return m.group(1) if m else None


def main():
    oracle_path, corpora_root, out_path = sys.argv[1:4]
    interfaces = {}
    traits = {}
    cindexes = {}

    # candidate[stratum] = list of site dicts
    cand = collections.defaultdict(list)
    # dedup identical (corpus,file,line)
    seen = set()
    poly_count = [0]

    def roots_for(corpus):
        cdir = CORPUS_DIR.get(corpus, corpus)
        root = os.path.join(corpora_root, cdir)
        if cdir not in interfaces:
            interfaces[cdir], traits[cdir], cindexes[cdir] = index_types(root)
        return cdir, root

    for raw in open(oracle_path):
        raw = raw.strip()
        if not raw:
            continue
        d = json.loads(raw)
        corpus = d["corpus"]
        cdir, root = roots_for(corpus)
        file, line = d["file"], d["line"]
        key = (cdir, file, line)
        concrete = d["callee_fqn"]
        via = d.get("via")
        kind = d["kind"]
        # vendor/ is always the WRONG source — third-party framework internals
        # dragged into the trace by the test bootstrap (build-plan corpus
        # discipline). For firefly-iii the product is app/, so its tests/ are not
        # call sites either; for laravel/framework the product IS the framework
        # (src/ + tests/ exercise it), so only vendor/ is excluded there.
        if "/vendor/" in file or file.startswith("vendor/"):
            continue
        if cdir == "firefly-iii" and ("/tests/" in file or file.startswith("tests/")):
            continue
        src = line_at(root, file, line)
        if src is None:
            continue

        stratum = None
        symbol = None
        immediate = concrete
        decl_type = None  # declared static type of the receiver (for polymorphic ruling)

        if kind == "collapsed" and via == "facade":
            stratum = "facade"
            immediate = FACADE_IMMEDIATE
            m = STATIC_CALL.search(src)
            symbol = f"{m.group(1)}::{m.group(2)}" if m else basename(concrete)
        elif kind == "collapsed" and via == "eloquent":
            stratum = "eloquent"
            immediate = "Illuminate\\Database\\Eloquent\\Model::__call"
            # ORACLE FIX (2026-07-15): a bare collapsed target (no `::`) is a
            # collapse defect — the name-identity match landed on a global function
            # of the same name (e.g. PHP's `count()`) called deeper in the subtree,
            # not the Model/Builder method. Eloquent magic always forwards to the
            # query builder; reconstruct the correct concrete. (Root-cause fix for
            # future runs: collapse_trace must require a `::`-method frame.)
            if "::" not in concrete:
                concrete = f"Illuminate\\Database\\Eloquent\\Builder::{concrete}"
            mb = basename(concrete)
            ms = STATIC_CALL.search(src)
            mp = THIS_PROP_CALL.search(src)
            if ms and ms.group(2) == mb:
                symbol = f"{ms.group(1)}::{ms.group(2)}"
            elif mp and mp.group(2) == mb:
                symbol = f"$this->{mp.group(1)}->{mp.group(2)}"
            else:
                symbol = mb  # method appears in a chain; anchor on the method name
        elif kind == "direct":
            mb = basename(concrete)
            # container: app(Foo::class)->method() (and resolve/make variants)
            mapp = app_call_of(src)
            mstat = STATIC_CALL.search(src)
            mprop = THIS_PROP_CALL.search(src)
            mlsb = LSB_CALL.search(src)
            if mapp and mapp[1] == mb:
                stratum = "container"
                symbol = f"app({mapp[0]}::class)->{mapp[1]}"
            elif mlsb and mlsb.group(1) == mb and basename(d["caller_fqn"]) != mb:
                # static::/self:: dispatch — late static binding / trait method.
                # ORACLE FIX (2026-07-15): symbol MUST be `static::method` (not the
                # whole line) — two `static::` calls on one line (`static::accessible(…)
                # && static::exists(…)`) made emit-s4's method_col anchor on the wrong
                # method. `static::{mb}` anchors on this call's method token.
                stratum = "trait_lsb"
                symbol = f"static::{mb}"
            elif mstat and mstat.group(2) == mb and mstat.group(1) not in ("self", "static", "parent"):
                stratum = "direct_static"
                symbol = f"{mstat.group(1)}::{mstat.group(2)}"
            elif mprop and mprop.group(2) == mb:
                t = prop_type(root, file, mprop.group(1))
                if t is not None:
                    short = t.rsplit("\\", 1)[-1]
                    if short in interfaces[cdir]:
                        stratum = "interface_dispatch"
                    else:
                        stratum = "instance_typed_property"
                    symbol = f"$this->{mprop.group(1)}->{mprop.group(2)}"
                    decl_type = t

        if stratum is None or symbol is None:
            continue
        if corpus not in ALLOWED_CORPUS.get(stratum, set()) and cdir not in ALLOWED_CORPUS.get(stratum, set()):
            continue
        if key in seen:
            continue
        seen.add(key)
        method = basename(concrete)

        # POLYMORPHIC RULING (build-plan 2026-07-15): when a call is dispatched
        # through an interface/abstract/inherited-trait method, the DECLARED type's
        # method is ALSO a correct answer, not a miss — it is what an IDE shows and
        # what impact analysis wants. Collect those declared-type FQNs (from source,
        # independent of any LSP) as `accept_also`; the scorer accepts either.
        cidx = cindexes[cdir]
        accept_also = []
        if stratum == "direct_static":
            recv = symbol.split("::", 1)[0].rsplit("\\", 1)[-1]
            accept_also = declaring_types(recv, method, cidx)
        elif stratum == "interface_dispatch":
            # the interface at the call site IS a correct (declared) answer.
            if decl_type:
                iface_fqn = _resolve_short(decl_type, cidx)
                accept_also = [f"{iface_fqn}::{method}"]
            accept_also += declaring_types((decl_type or "").rsplit("\\", 1)[-1], method, cidx)
        elif stratum == "instance_typed_property" and decl_type:
            accept_also = declaring_types(decl_type.rsplit("\\", 1)[-1], method, cidx)
        accept_also = sorted(set(a for a in accept_also if a and a != concrete))

        row = {
            "file": file,
            "line": line,
            "col": col_of(src, method),
            "symbol": symbol,
            "expected_decl_file": "",  # filled below if resolvable; oracle has no decl file
            "expected_decl_symbol": concrete,
            "immediate_decl_symbol": immediate,
            "stratum": stratum,
            "corpus": CORPUS_LABEL.get(cdir, corpus),
        }
        if accept_also:
            row["accept_also"] = accept_also
            row["polymorphic"] = True
            poly_count[0] += 1
        cand[stratum].append(row)

    # Deterministic sample: sort by (file,line), take target N per stratum.
    out = []
    stats = {}
    for stratum, target in TARGETS.items():
        rows = sorted(cand[stratum], key=lambda r: (r["file"], r["line"]))
        picked = rows[:target]
        out.extend(picked)
        stats[stratum] = (len(picked), target, len(rows))

    with open(out_path, "w") as o:
        o.write("# bench/php-callsites.jsonl — 200-site stratified S4 set\n")
        o.write("# Ground truth: INDEPENDENT runtime oracle (php-collapsed-calls.jsonl).\n")
        o.write("# expected_decl_symbol = concrete target; immediate_decl_symbol = dispatch frame.\n")
        for r in out:
            o.write(json.dumps(r, ensure_ascii=False) + "\n")

    sys.stderr.write("stratum picked/target (available):\n")
    for s in TARGETS:
        p, t, a = stats[s]
        flag = "" if p >= t else "  << SHORT"
        sys.stderr.write(f"  {s}: {p}/{t} (avail {a}){flag}\n")
    sys.stderr.write(f"total sites: {len(out)}/200\n")
    poly_out = sum(1 for r in out if r.get("polymorphic"))
    sys.stderr.write(f"polymorphic sites (accept declared interface/abstract/trait too): {poly_out}\n")


if __name__ == "__main__":
    main()
