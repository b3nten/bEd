"""Language servers: a Rust file in a Cargo project gets rust-analyzer. The
status bar shows the server and the file's errors; Go to Definition opens the
definition in another file; hovering a name shows its documentation; typing
offers completions, and Enter accepts one. Needs rust-analyzer installed."""
import shutil
import tempfile
import time
from pathlib import Path
from bed import Bed

if not shutil.which("rust-analyzer") and not (Path.home() / ".cargo/bin/rust-analyzer").exists():
    print("skipped: rust-analyzer isn't installed")
    raise SystemExit(0)

MAIN = """mod other;

fn main() {
    other::helper();
    let count: u32 = "seven";
}
"""


def until(bed, check, what, seconds=60):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if check():
            return
        bed.wait(10)
    raise AssertionError(f"never: {what}")


def editor(bed):
    return next(w for w in bed.widgets() if w["role"] == "TextInput")


def settled(bed, seconds=2.0):
    """rust-analyzer is ready (the status bar's global status says so) and
    idle (no activity of its own), and stays so for `seconds`: it reports
    loading only once it has started."""
    deadline = time.monotonic() + 180
    since = None
    while time.monotonic() < deadline:
        idle = not any(
            (w.get("label") or "").startswith("rust-analyzer: ") for w in bed.widgets()
        )
        if bed.exists(contains="rust-analyzer: ready") and idle:
            since = since or time.monotonic()
            if time.monotonic() - since >= seconds:
                return
        else:
            since = None
        bed.wait(10)
    raise AssertionError("never: rust-analyzer settles")


def row(bed, name):
    return min(bed.find_all(name), key=lambda widget: widget["rect"][0])


with tempfile.TemporaryDirectory() as folder:
    root = Path(folder)
    (root / "Cargo.toml").write_text('[package]\nname = "probe"\nversion = "0.1.0"\nedition = "2021"\n')
    (root / "src").mkdir()
    (root / "src" / "main.rs").write_text(MAIN)
    (root / "src" / "other.rs").write_text("pub fn helper() {}\n")

    with Bed(folder) as bed:
        until(bed, lambda: bed.exists("src"), "the root is listed")
        bed.click(row(bed, "src"))
        until(bed, lambda: bed.exists("main.rs"), "src opens")
        x0, y0, x1, y1 = row(bed, "main.rs")["rect"]
        at = {"move": {"x": (x0 + x1) / 2, "y": (y0 + y1) / 2}}
        bed.input(at, {"press": "Left"}, {"release": "Left"}, {"press": "Left"}, {"release": "Left"})

        until(bed, lambda: bed.exists(contains="rust-analyzer"), "the server shows in the status bar")
        window = bed.status()["window"]
        def bar_labels():
            return [w.get("label") or w.get("value") or "" for w in bed.widgets()
                    if w.get("rect") and w["rect"][1] > window["height"] - 40]
        until(bed, lambda: any("1 error" in label and "rust-analyzer" not in label
                               for label in bar_labels()), "the type error is reported")
        bed.screenshot("language-servers")

        # The caret onto `helper` (line 4, after `    other::`), then F12.
        for _ in range(3):
            bed.key("ArrowDown")
        for _ in range(12):
            bed.key("ArrowRight")
        settled(bed)
        bed.key("F12")
        until(bed, lambda: bed.exists("other.rs") and len(bed.find_all("other.rs", role="Button")) == 2,
              "the definition opens", seconds=30)
        bed.screenshot("language-servers-definition")

        # Back to main.rs. Hovering `helper` (line 4, column 13) shows it.
        bed.click(max(bed.find_all("main.rs"), key=lambda widget: widget["rect"][0]))
        until(bed, lambda: editor(bed)["focused"], "main.rs is focused")
        x0, y0, x1, y1 = editor(bed)["rect"]
        cell, line = 9.6, 20.5
        bed.move(x0 + 8 + 14 * cell, y0 + 6 + 3.5 * line)
        until(bed, lambda: bed.exists(contains="pub fn helper"), "the hover shows", seconds=20)
        bed.screenshot("language-servers-hover")

        # A new line typing `other::hel`: the menu offers `helper`; Enter takes it.
        bed.click((x1 - 20, y0 + 6 + 3.5 * line))
        bed.key("Enter")
        # Typed as a person would: the word after `::` asks for completions.
        bed.type("other::")
        bed.type("hel")
        until(bed, lambda: bed.exists("helper()"), "completions are offered", seconds=20)
        bed.screenshot("language-servers-completion")
        bed.key("Enter")
        until(bed, lambda: (editor(bed).get("value") or "").count("other::helper()") == 2,
              "the completion is inserted")
        assert not bed.status()["errors"], bed.status()["errors"]
