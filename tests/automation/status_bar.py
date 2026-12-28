"""Status bar: shows the workspace, falls back to the focused panel's title at
its right, and reports failed saves there (several at once) instead of in a
dialog."""
import os
import stat

from bed import Bed


def bar_widgets(bed):
    height = bed.status()["window"]["height"]
    return [w for w in bed.widgets()
            if w.get("rect") and w["rect"][1] > height - 40 and (w.get("label") or w.get("value"))]


with Bed() as bed:

    # Settings are saved in the global store and the default workspace in its
    # store; make both read-only so saving them fails, twice.
    global_dir = bed.config / "global"
    workspace_dir = bed.config / "workspaces" / "default"
    assert workspace_dir.is_dir(), "the default workspace's store"
    modes = [(folder, folder.stat().st_mode) for folder in (global_dir, workspace_dir)]
    for folder, _ in modes:
        os.chmod(folder, stat.S_IRUSR | stat.S_IXUSR)
    try:
        bed.key("Primary+Comma")
        # The focused panel falls back to its title at the right of the bar.
        window = bed.status()["window"]
        named = []
        for _ in range(100):
            named = [w for w in bed.find_all("Settings", role="Label") if w["rect"][1] > window["height"] - 40]
            if named:
                break
            bed.wait(5)
        assert named and named[0]["rect"][0] > window["width"] / 2, "the focused panel's title isn't at the right"
        # The workspace is still described in the global status's widget label.
        assert bed.exists(contains="Default workspace"), "the workspace isn't in the status bar"

        # Opening Settings changed the world snapshot, which can't be saved.
        for _ in range(100):
            if bed.exists(contains="Couldn't save world"):
                break
            bed.wait(5)
        assert bed.exists(contains="Couldn't save world"), "the failed world save wasn't reported"

        # Changing a setting can't be saved either: a second notification.
        bed.click(bed.find(role="CheckBox"))
        for _ in range(100):
            if bed.exists(contains="Couldn't save settings"):
                break
            bed.wait(5)
        assert bed.exists(contains="Couldn't save settings"), "the failed settings save wasn't reported"
        assert not bed.exists(role="Dialog"), "it was a dialog"
        settings = next(w for w in bar_widgets(bed) if "Couldn't save settings" in (w.get("label") or ""))
        world = next(w for w in bar_widgets(bed) if "Couldn't save world" in (w.get("label") or ""))
        assert settings["id"] != world["id"], "one notification replaced the other"
        assert str(global_dir) in settings["label"], "the notification isn't shown in full"
        assert str(workspace_dir) in world["label"], "the notification isn't shown in full"
        assert settings["rect"][0] < world["rect"][0], "the newest notification isn't first"
        assert settings["rect"][1] > bed.find("Appearance")["rect"][1], "not along the bottom"
        bed.screenshot("status-bar-error")
    finally:
        for folder, mode in modes:
            os.chmod(folder, mode)
