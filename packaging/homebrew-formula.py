#!/usr/bin/env python3
"""Print the Homebrew formula for the release whose binaries are in <dist-dir>.

Usage: homebrew-formula.py <dist-dir>
"""
import hashlib
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGETS = {
    ("macos", "arm"): "aarch64-apple-darwin",
    ("macos", "intel"): "x86_64-apple-darwin",
    ("linux", "arm"): "aarch64-unknown-linux-musl",
    ("linux", "intel"): "x86_64-unknown-linux-musl",
}


def main() -> None:
    dist = Path(sys.argv[1])
    version = re.search(r'^version = "(.+)"', (ROOT / "Cargo.toml").read_text(), re.M)[1]
    base = f"https://github.com/escapeboy/greda/releases/download/v{version}"
    out = [
        "class Greda < Formula",
        '  desc "Local code intelligence engine and MCP server for AI coding agents"',
        '  homepage "https://github.com/escapeboy/greda"',
        f'  version "{version}"',
        '  license "MIT"',
    ]
    for system in ("macos", "linux"):
        out += ["", f"  on_{system} do"]
        for cpu in ("arm", "intel"):
            name = f"greda-{TARGETS[system, cpu]}"
            digest = hashlib.sha256((dist / name).read_bytes()).hexdigest()
            out += [
                f"    on_{cpu} do",
                f'      url "{base}/{name}"',
                f'      sha256 "{digest}"',
                "    end",
            ]
        out.append("  end")
    out += [
        "",
        "  def install",
        '    bin.install Dir["greda-*"].first => "greda"',
        "  end",
        "",
        "  test do",
        '    (testpath/"a.php").write "<?php function a() {}"',
        '    system bin/"greda", "index", testpath',
        "  end",
        "end",
    ]
    print("\n".join(out))


if __name__ == "__main__":
    main()
