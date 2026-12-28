"""Status bar: a focused editor shows its language and diagnostics counts only
(not its caret or selection); a panel without status items (Files) falls back
to its title and doesn't remember the editor's status."""
import tempfile
from pathlib import Path
from bed import Bed


def until(bed, check, what):
    for _ in range(200):
        if check():
            return
        bed.wait(5)
    raise AssertionError(f"never: {what}")


def row(bed, name):
    """The tree's row (tabs with the same name are further right)."""
    return min(bed.find_all(name), key=lambda widget: widget["rect"][0])


def double_click(bed, widget):
    x0, y0, x1, y1 = widget["rect"]
    at = {"move": {"x": (x0 + x1) / 2, "y": (y0 + y1) / 2}}
    bed.input(at, {"press": "Left"}, {"release": "Left"}, {"press": "Left"}, {"release": "Left"})


def bar(bed):
    """The status bar's texts, left to right."""
    height = bed.status()["window"]["height"]
    widgets = [w for w in bed.widgets()
               if w.get("rect") and w["rect"][1] > height - 40 and (w.get("label") or w.get("value"))]
    return [(w.get("label") or w.get("value")) for w in sorted(widgets, key=lambda w: w["rect"][0])]


with tempfile.TemporaryDirectory() as folder:
    (Path(folder) / "main.rs").write_text("fn main() {\n    println!(\"hi\");\n}\n")

    with Bed(folder) as bed:
        until(bed, lambda: bed.exists("main.rs"), "the root is listed")
        double_click(bed, row(bed, "main.rs"))
        until(bed, lambda: bed.exists(contains="println"), "main.rs opens")
        until(bed, lambda: "Rust" in bar(bed), "the language is shown")

        # Moving and selecting in the editor puts neither a caret nor a
        # selection in the bar; a clean file has no diagnostics counts.
        bed.key("Down")
        bed.key("End")
        bed.key("Shift+Home")
        bed.wait(5)
        texts = bar(bed)
        assert not any("Ln " in text or "Col " in text or "selected" in text or "caret" in text
                       for text in texts), texts
        assert not any("main.rs" in text for text in texts), "the editor fell back to its title"
        assert not any("error" in text.lower() or "warning" in text.lower() for text in texts), texts
        bed.screenshot("status_bar_editor")

        # Files has no status items: its title falls back, without remembering
        # the editor's language or diagnostics.
        bed.click(row(bed, "main.rs"))
        until(bed, lambda: "Files" in bar(bed), "the panel's title is shown")
        texts = bar(bed)
        assert "Rust" not in texts, "the editor's status was remembered"
        assert not any("Ln " in text or "selected" in text for text in texts), texts
        bed.screenshot("status_bar_files_focused")
