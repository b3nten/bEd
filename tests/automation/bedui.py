"""The bedtime-ui playground (src/bedui): its three panels open on the first
run, each story draws when it's chosen (a screenshot of each, in the dark
and the light theme, in target/automation), and a control changes the story."""
import shutil
import tempfile
from bed import Bed

STORIES = [
    "Overview", "Tokens", "Palette", "Icons", "Text", "Link and Tip", "Button",
    "Checkbox and Toggle", "Segmented", "Select", "Slider", "Text Field", "Text Area",
    "Number Field", "Color Field", "List Row and Menu", "Submenu and ComboBox", "Breadcrumbs",
    "Badge", "Progress Bar", "Spinner", "Section and Separator", "Row and Column", "Card", "Table",
    "Code View", "Hex Viewer", "Data Tree", "Markdown View", "Image View", "Floating", "Tree Rows",
    "Picker", "UI Viewport", "Error Dialog", "Actions and Settings",
]


def until(bed, check, what):
    for _ in range(200):
        if check():
            return
        bed.wait(5)
    bed.screenshot("bedui-failed")
    raise AssertionError(f"never: {what}")


def search(bed, text):
    bed.click("Filter stories", role="TextInput")
    bed.key("Primary+A")
    bed.type(text)


def choose(bed, story):
    search(bed, story)
    until(bed, lambda: bed.exists(story, role="Button"), f"row for {story}")
    bed.click(story, role="Button")
    until(bed, lambda: len(bed.find_all(story, role="Label")) >= 2, f"canvas and controls for {story}")


def gallery(bed, prefix):
    until(bed, lambda: bed.exists("Checklist progress", role="ProgressIndicator"), "overview draws")
    bed.screenshot(prefix + "home")
    assert bed.find("Checklist progress")["numeric_value"] == 50
    for story in STORIES:
        choose(bed, story)
        bed.wait(10)
        bed.screenshot(prefix + story.lower().replace(" ", "-"))


config = tempfile.mkdtemp(prefix="bedui-automation-")
try:
    with Bed(app="bedui", config=config) as bed:
        gallery(bed, "bedui-")
        search(bed, "nonexistent")
        until(bed, lambda: bed.exists("No matching stories"), "empty results")
        search(bed, "NumberField")
        bed.key("Enter")
        until(bed, lambda: bed.exists("Indent width"), "Enter opens a matching component")
        choose(bed, "Overview")
        bed.click("Complete all")
        until(bed, lambda: bed.exists("Ready"), "the checklist is complete")
        assert bed.find("Checklist progress")["numeric_value"] == 100
        choose(bed, "Button")
        until(bed, lambda: bed.exists("Save changes"), "the Button story draws")
        until(bed, lambda: bed.exists("Disabled"), "its controls draw")
        bed.click("Save changes")
        until(bed, lambda: bed.exists("Clicks: 1"), "button response")
        bed.click("Icon")
        bed.wait(20)
        bed.screenshot("bedui-button-icon")
        bed.click("Disabled")
        bed.wait(20)
        bed.screenshot("bedui-button-disabled")

        until(bed, lambda: bed.find("Save changes")["disabled"], "button disabled")
        choose(bed, "Overview")
        assert bed.exists("Ready")
        bed.click("Reset story")
        until(bed, lambda: bed.exists("In progress"), "checklist reset")
        choose(bed, "Button")
        assert bed.exists("Clicks: 1") and bed.find("Save changes")["disabled"]
        bed.click("Reset story")
        until(bed, lambda: bed.exists("Clicks: 0") and not bed.find("Save changes")["disabled"], "button reset")

        choose(bed, "Text Field")
        bed.click("Search files", role="TextInput")
        bed.type("needle")
        # The story filter has a clear button too; the field's is the rightmost.
        clear = lambda: max(bed.find_all("Clear", role="Button"), key=lambda w: w["rect"][0])
        until(bed, lambda: bed.exists("Clear", role="Button"), "clear button shows")
        bed.wait(20)
        bed.screenshot("bedui-text-field-clear")
        x0, y0, x1, y1 = clear()["rect"]
        bed.move((x0 + x1) / 2, (y0 + y1) / 2)
        bed.wait(40)
        bed.screenshot("bedui-text-field-clear-hover")
        bed.click(clear())
        until(
            bed,
            lambda: bed.find("Search files", role="TextInput")["value"] == "",
            "the clear button empties the field",
        )

        choose(bed, "Color Field")
        bed.click(role="ColorWell")
        bed.wait(150)
        bed.screenshot("bedui-color-picker-open")
        bed.key("Escape")
        bed.wait(30)

        choose(bed, "Select")
        until(bed, lambda: bed.exists("Chosen: GET"), "the Select story draws")
        bed.click("GET", role="ComboBox")
        until(bed, lambda: bed.exists("DELETE"), "the options show")
        bed.wait(150)  # the list fades in
        bed.screenshot("bedui-select-open")
        bed.click("DELETE")
        until(bed, lambda: bed.exists("Chosen: DELETE"), "the option is chosen")

        # A searchable one narrows as you type, and Enter chooses the best match.
        bed.click("Rust", role="ComboBox")
        until(bed, lambda: bed.exists("Search"), "the search field shows")
        bed.type("type")
        until(bed, lambda: bed.exists("TypeScript") and not bed.exists("Haskell"), "the list narrows")
        bed.wait(150)
        bed.screenshot("bedui-select-search")
        bed.key("Enter")
        until(bed, lambda: bed.exists("Chosen: TypeScript"), "Enter chooses the match")

        choose(bed, "Submenu and ComboBox")
        bed.click("View options")
        until(bed, lambda: bed.exists(contains="Sort by"), "nested menu entry")
        x0, y0, x1, y1 = bed.find(contains="Sort by")["rect"]
        bed.move((x0 + x1) / 2, (y0 + y1) / 2)
        until(bed, lambda: bed.exists("Date"), "submenu opens")
        bed.wait(150)
        bed.screenshot("bedui-submenu-open")
        bed.click("Date")
        until(bed, lambda: bed.exists("Sorted by Date"), "submenu changes sort order")
        choose(bed, "Tree Rows")
        bed.click("palette.rs")
        until(bed, lambda: bed.exists("Selected: palette.rs"), "tree row selected")
        bed.click("src")
        until(bed, lambda: not bed.exists("palette.rs"), "tree collapses")
        choose(bed, "Floating")
        bed.click("Next swatch")
        until(bed, lambda: bed.exists(contains="Success ·"), "floating toolbar advances")
        choose(bed, "Spinner")
        bed.click("Motion")
        until(bed, lambda: bed.find("Motion")["toggled"] == "False", "reduce motion")
        bed.click("Motion")
        until(bed, lambda: bed.find("Motion")["toggled"] == "True", "restore motion")
        choose(bed, "Error Dialog")
        bed.click("Open dialog")
        until(bed, lambda: bed.exists("OK"), "modal opens")
        bed.wait(20)
        bed.screenshot("bedui-error-dialog-open")
        bed.key("Escape")
        until(bed, lambda: not bed.exists("OK"), "modal closes")
        choose(bed, "Palette")
        current = "Everforest Dark Medium"
        for theme in ["Everforest Light Medium", "Catppuccin Mocha", "Tokyo Night"]:
            bed.click(current, role="ComboBox")
            until(bed, lambda: bed.exists("Search", role="TextInput"), "theme search opens")
            bed.type(theme)
            until(bed, lambda: bed.exists(theme, role="Button"), f"theme option: {theme}")
            bed.key("Enter")
            until(bed, lambda: bed.exists(theme, role="Label"), f"palette applies {theme}")
            current = theme
        choose(bed, "Actions and Settings")
        until(bed, lambda: bed.exists("Rainbow caret"), "the bound story draws")
        def both(on):
            labels = ("Rainbow caret", "The same setting, as a checkbox")
            return all(bed.find(label, role="CheckBox")["toggled"] == str(on) for label in labels)

        assert both(True), "the setting starts on"
        bed.click("Rainbow caret")
        until(bed, lambda: both(False), "flipping one changes the setting, and so the other")
        bed.screenshot("bedui-bound")
        bed.click("Settings")
        until(bed, lambda: bed.exists("Appearance"), "the action button opens Settings")
        bed.click("Canvas")

        # A checkbox ticks.
        choose(bed, "Checkbox and Toggle")
        until(bed, lambda: bed.exists("Show hidden files"), "the Checkbox story draws")
        bed.click("Show hidden files")
        bed.wait(20)
        bed.screenshot("bedui-checkbox-ticked")
        assert bed.exists("Tokyo Night", role="ComboBox")
        bed.call("bedtime.invoke", {"command": "app.quit"})
        assert bed.process.wait(10) == 0

    with Bed(app="bedui", config=config) as bed:
        until(bed, lambda: bed.exists("Tokyo Night", role="ComboBox"), "chosen theme persists")

    with Bed(app="bedui", settings={"appearance.theme": '"everforest-light-medium"'}) as bed:
        gallery(bed, "bedui-light-")
        bed.invoke("settings.show")
        until(bed, lambda: bed.exists("Appearance") and len(bed.find_all("Everforest Light Medium", role="ComboBox")) == 2,
              "Settings and Controls show the same theme")
finally:
    shutil.rmtree(config, ignore_errors=True)
