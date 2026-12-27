#!/usr/bin/env python3
"""Build the manual, correcting MyST's legacy Typst table and arrow output."""

from pathlib import Path
import re
import shutil
import subprocess
import sys


DOCS = Path(__file__).resolve().parents[1] / "docs"
TABLEX_IMPORT = '#import "@preview/tablex:0.0.9": tablex, cellx, hlinex, vlinex'
NATIVE_TABLES = """// Copperline's Markdown tables use integer column counts and one header row.
// Native tables repeat that header without tablex's non-converging page state.
#let tablex(columns: 1, header-rows: 0, repeat-header: false, ..args) = {
  let cells = args.pos()
  let headers = columns * header-rows
  table(columns: columns, ..args.named(),
    table.header(repeat: repeat-header, ..cells.slice(0, headers)),
    ..cells.slice(headers))
}
#let cellx = table.cell"""

# Match fenced raw blocks (``` ... ```) before inline backtick spans so a single
# backtick inside a fenced block cannot break prose/code parity.
TYPST_CODE_RE = re.compile(r"(```[\s\S]*?```|`[^`\n]*`)")


def configure_manual_root(root_source: Path) -> None:
    """Turn the lapreprint paper layout into a manual with a table of contents."""
    text = root_source.read_text()
    # Replace academic preprint badges/citations with clean manual headers.
    if 'title: "Copperline",' in text and "open-access:" not in text:
        text = text.replace(
            '  title: "Copperline",\n',
            '  title: "Copperline",\n'
            '  short-title: "Copperline Manual",\n'
            '  short-citation: "copperline.dev",\n'
            '  open-access: false,\n'
            '  kind: "User & Developer Manual",\n',
            1,
        )
    # Insert a clickable table of contents before the first chapter.
    imports_marker = '#import "myst-imports.typ": *\n'
    if imports_marker in text and "#outline(" not in text:
        text = text.replace(
            imports_marker,
            imports_marker
            + '\n#outline(title: "Contents", depth: 2, indent: auto)\n'
            + "#pagebreak()\n",
            1,
        )
    root_source.write_text(text)


def repair_generated_sources(directory: Path) -> None:
    """Only modify generated sources; Markdown and downloaded templates stay intact."""
    imports = directory / "myst-imports.typ"
    text = imports.read_text()
    if TABLEX_IMPORT in text:
        # Refuse newly introduced tablex features until they have a native mapping.
        for source in directory.glob("copperline-*.typ"):
            content = source.read_text()
            calls = re.findall(r"#tablex\(([^\n]+)", content)
            if any(not re.fullmatch(
                r"columns: [2-8], header-rows: 1, repeat-header: true, "
                r"\.\.tableStyle, \.\.columnStyle,", call
            ) for call in calls):
                raise ValueError(f"Unmapped tablex arguments in {source.name}")
            if re.search(r"\b(?:hlinex|vlinex)\s*\(", content):
                raise ValueError(f"Unmapped tablex lines in {source.name}")
            cells = re.findall(r"\bcellx\(([^\n]+)", content)
            if any(not re.fullmatch(r"align: (?:left|center|right), \)\[", cell) for cell in cells):
                raise ValueError(f"Unmapped tablex cell in {source.name}")
        imports.write_text(text.replace(TABLEX_IMPORT, NATIVE_TABLES))

    for source in directory.glob("copperline-*.typ"):
        # MyST 1.10 emits the symbol's name without its Typst expression prefix.
        # Only standalone prose occurrences are changed; raw code is preserved.
        text = source.read_text()
        parts = TYPST_CODE_RE.split(text)
        for index in range(0, len(parts), 2):
            # MyST does not escape a slash in front of emphasis: Markdown
            # "menu/**Open with**" becomes Typst "menu/*Open with*", and "/*" in
            # markup opens a block comment that silently drops the rest of the
            # chapter from the PDF. Refuse it instead of shipping a truncated
            # manual.
            comment = parts[index].find("/*")
            if comment >= 0:
                context = parts[index][max(0, comment - 30):comment + 30].replace("\n", " ")
                raise ValueError(
                    f"Typst comment opener '/*' in {source.name} prose near {context!r}; "
                    "reword the Markdown so no slash precedes emphasis"
                )
            parts[index] = re.sub(r"(?<![\w.#])arrow\.r(?![\w.])", "#sym.arrow.r", parts[index])
        source.write_text("".join(parts))

    frontmatter = directory / "frontmatter.typ"
    if frontmatter.exists():
        text = frontmatter.read_text()
        frontmatter.write_text(text.replace("```<svg", "``` <svg"))


def main() -> None:
    subprocess.run([sys.executable, str(DOCS.parent / "tools" / "prepare-docs.py")], check=True)
    temporary = DOCS / "_build" / "temp"
    before = set(temporary.glob("*/copperline.typ"))
    subprocess.run(["myst", "build", "--pdf", *sys.argv[1:]], cwd=DOCS, check=True)
    generated = set(temporary.glob("*/copperline.typ")) - before
    if len(generated) != 1:
        raise RuntimeError(f"Expected one new manual source, found {len(generated)}")
    source = generated.pop()
    try:
        configure_manual_root(source)
        repair_generated_sources(source.parent)
        subprocess.run([
            "typst", "compile", str(source),
            str(DOCS / "_build" / "exports" / "copperline.pdf"),
        ], cwd=DOCS, check=True)
    finally:
        shutil.rmtree(source.parent, ignore_errors=True)
    print("Manual compiled with native tables, table of contents, and corrected menu arrows.")


if __name__ == "__main__":
    main()
