#!/usr/bin/env python3
"""Synthetic PHP corpus generator — controls (distinct symbols, distinct edges).

The S1 RSS bound (ADR-0001) claims peak memory tracks DISTINCT SYMBOLS, not the
edge stream. To measure that directly we need corpora where we hold symbols fixed
and vary edges (and vice versa). This generator does exactly that.

Shape: `classes` PHP classes, each with `methods` methods, each method body calling
`fanout` DISTINCT sibling methods (`$this->m0(); ... $this->m{fanout-1}();`).
  - distinct SYMBOLS  ~= classes * (methods + 1)      (classes + their methods)
  - distinct EDGES    ~= classes * methods * fanout    (each caller->fanout callees)
So: hold (classes, methods) fixed and raise `fanout` -> edges grow, symbols constant.
    raise `classes` -> both grow together.

The callees are the class's OWN methods, so no new symbols are introduced by edges.

Usage: gen_synthetic.py <out_dir> <classes> <methods> <fanout> [classes_per_file]
"""
import os
import sys


def main() -> int:
    out_dir, classes, methods, fanout = (
        sys.argv[1],
        int(sys.argv[2]),
        int(sys.argv[3]),
        int(sys.argv[4]),
    )
    per_file = int(sys.argv[5]) if len(sys.argv) > 5 else 1
    fanout = min(fanout, methods)
    os.makedirs(out_dir, exist_ok=True)

    def class_src(c: int) -> str:
        lines = [f"class C{c} {{"]
        for m in range(methods):
            body = " ".join(f"$this->m{j}();" for j in range(fanout))
            lines.append(f"    function m{m}() {{ {body} }}")
        lines.append("}")
        return "\n".join(lines)

    fileno = 0
    for start in range(0, classes, per_file):
        chunk = range(start, min(start + per_file, classes))
        body = "\n".join(class_src(c) for c in chunk)
        with open(os.path.join(out_dir, f"F{fileno}.php"), "w") as f:
            f.write("<?php\n" + body + "\n")
        fileno += 1
    sym = classes * (methods + 1)
    edg = classes * methods * fanout
    print(f"generated {fileno} files ({classes} classes) in {out_dir}: ~{sym} symbols, "
          f"~{edg} edges (classes={classes} methods={methods} fanout={fanout})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
