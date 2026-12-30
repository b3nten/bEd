//! Experimental pixel-art icon pack (based on `pixelarticons` + custom glyphs).
//!
//! Registered at `IconTier::App` so it overrides every crate's `Library` icon
//! pack and bEd's default titlebar icons.
use bedtime::ui::{IconPack, IconRegistryAppExt as _, IconTier};
use bevy::prelude::*;

pub const PACK: &[(&str, &[u8])] = &[
    ("audio/spectrum", include_bytes!("assets/icons/pixel/audio/spectrum.svg")),
    ("bed/celeste", include_bytes!("assets/icons/pixel/bed/celeste.svg")),
    ("bed/menu", include_bytes!("assets/icons/pixel/bed/menu.svg")),
    ("code/symbol-element", include_bytes!("assets/icons/pixel/code/symbol-element.svg")),
    ("code/symbol-function", include_bytes!("assets/icons/pixel/code/symbol-function.svg")),
    ("code/symbol-interface", include_bytes!("assets/icons/pixel/code/symbol-interface.svg")),
    ("code/symbol-macro", include_bytes!("assets/icons/pixel/code/symbol-macro.svg")),
    ("code/symbol-module", include_bytes!("assets/icons/pixel/code/symbol-module.svg")),
    ("code/symbol-rule", include_bytes!("assets/icons/pixel/code/symbol-rule.svg")),
    ("code/symbol-section", include_bytes!("assets/icons/pixel/code/symbol-section.svg")),
    ("code/symbol-variable", include_bytes!("assets/icons/pixel/code/symbol-variable.svg")),
    ("code/symbol-variant", include_bytes!("assets/icons/pixel/code/symbol-variant.svg")),
    ("file/archive", include_bytes!("assets/icons/pixel/file/archive.svg")),
    ("file/audio", include_bytes!("assets/icons/pixel/file/audio.svg")),
    ("file/bash", include_bytes!("assets/icons/pixel/file/bash.svg")),
    ("file/coffee", include_bytes!("assets/icons/pixel/file/coffee.svg")),
    ("file/config", include_bytes!("assets/icons/pixel/file/config.svg")),
    ("file/css", include_bytes!("assets/icons/pixel/file/css.svg")),
    ("file/database", include_bytes!("assets/icons/pixel/file/database.svg")),
    ("file/default", include_bytes!("assets/icons/pixel/file/default.svg")),
    ("file/docker", include_bytes!("assets/icons/pixel/file/docker.svg")),
    ("file/extension", include_bytes!("assets/icons/pixel/file/extension.svg")),
    ("file/font", include_bytes!("assets/icons/pixel/file/font.svg")),
    ("file/git", include_bytes!("assets/icons/pixel/file/git.svg")),
    ("file/github", include_bytes!("assets/icons/pixel/file/github.svg")),
    ("file/gitlab", include_bytes!("assets/icons/pixel/file/gitlab.svg")),
    ("file/html", include_bytes!("assets/icons/pixel/file/html.svg")),
    ("file/image", include_bytes!("assets/icons/pixel/file/image.svg")),
    ("file/javascript", include_bytes!("assets/icons/pixel/file/javascript.svg")),
    ("file/json", include_bytes!("assets/icons/pixel/file/json.svg")),
    ("file/license", include_bytes!("assets/icons/pixel/file/license.svg")),
    ("file/markdown", include_bytes!("assets/icons/pixel/file/markdown.svg")),
    ("file/npm", include_bytes!("assets/icons/pixel/file/npm.svg")),
    ("file/python", include_bytes!("assets/icons/pixel/file/python.svg")),
    ("file/react", include_bytes!("assets/icons/pixel/file/react.svg")),
    ("file/ruby", include_bytes!("assets/icons/pixel/file/ruby.svg")),
    ("file/rust", include_bytes!("assets/icons/pixel/file/rust.svg")),
    ("file/spreadsheet", include_bytes!("assets/icons/pixel/file/spreadsheet.svg")),
    ("file/typescript", include_bytes!("assets/icons/pixel/file/typescript.svg")),
    ("file/video", include_bytes!("assets/icons/pixel/file/video.svg")),
    ("file/yaml", include_bytes!("assets/icons/pixel/file/yaml.svg")),
    ("font/grid", include_bytes!("assets/icons/pixel/font/grid.svg")),
    ("font/type", include_bytes!("assets/icons/pixel/font/type.svg")),
    ("git/arrow-down-to-line", include_bytes!("assets/icons/pixel/git/arrow-down-to-line.svg")),
    ("git/arrow-up-from-line", include_bytes!("assets/icons/pixel/git/arrow-up-from-line.svg")),
    ("git/cloud-download", include_bytes!("assets/icons/pixel/git/cloud-download.svg")),
    ("notes/notebook", include_bytes!("assets/icons/pixel/notes/notebook.svg")),
    ("search/replace-all", include_bytes!("assets/icons/pixel/search/replace-all.svg")),
    ("search/replace", include_bytes!("assets/icons/pixel/search/replace.svg")),
    ("ui/bot", include_bytes!("assets/icons/pixel/ui/bot.svg")),
    ("ui/box", include_bytes!("assets/icons/pixel/ui/box.svg")),
    ("ui/chevron-down", include_bytes!("assets/icons/pixel/ui/chevron-down.svg")),
    ("ui/chevron-left", include_bytes!("assets/icons/pixel/ui/chevron-left.svg")),
    ("ui/chevron-right", include_bytes!("assets/icons/pixel/ui/chevron-right.svg")),
    ("ui/chevron-up", include_bytes!("assets/icons/pixel/ui/chevron-up.svg")),
    ("ui/circle-alert", include_bytes!("assets/icons/pixel/ui/circle-alert.svg")),
    ("ui/close", include_bytes!("assets/icons/pixel/ui/close.svg")),
    ("ui/code", include_bytes!("assets/icons/pixel/ui/code.svg")),
    ("ui/debug", include_bytes!("assets/icons/pixel/ui/debug.svg")),
    ("ui/diagnostics", include_bytes!("assets/icons/pixel/ui/diagnostics.svg")),
    ("ui/external-link", include_bytes!("assets/icons/pixel/ui/external-link.svg")),
    ("ui/files", include_bytes!("assets/icons/pixel/ui/files.svg")),
    ("ui/filter", include_bytes!("assets/icons/pixel/ui/filter.svg")),
    ("ui/fit", include_bytes!("assets/icons/pixel/ui/fit.svg")),
    ("ui/folder-open", include_bytes!("assets/icons/pixel/ui/folder-open.svg")),
    ("ui/folder", include_bytes!("assets/icons/pixel/ui/folder.svg")),
    ("ui/git-branch", include_bytes!("assets/icons/pixel/ui/git-branch.svg")),
    ("ui/hex", include_bytes!("assets/icons/pixel/ui/hex.svg")),
    ("ui/info", include_bytes!("assets/icons/pixel/ui/info.svg")),
    ("ui/key-command", include_bytes!("assets/icons/pixel/ui/key-command.svg")),
    ("ui/key-control", include_bytes!("assets/icons/pixel/ui/key-control.svg")),
    ("ui/key-option", include_bytes!("assets/icons/pixel/ui/key-option.svg")),
    ("ui/key-shift", include_bytes!("assets/icons/pixel/ui/key-shift.svg")),
    ("ui/layers", include_bytes!("assets/icons/pixel/ui/layers.svg")),
    ("ui/lock", include_bytes!("assets/icons/pixel/ui/lock.svg")),
    ("ui/minus", include_bytes!("assets/icons/pixel/ui/minus.svg")),
    ("ui/moon", include_bytes!("assets/icons/pixel/ui/moon.svg")),
    ("ui/new-file", include_bytes!("assets/icons/pixel/ui/new-file.svg")),
    ("ui/panel-left", include_bytes!("assets/icons/pixel/ui/panel-left.svg")),
    ("ui/pause", include_bytes!("assets/icons/pixel/ui/pause.svg")),
    ("ui/pin", include_bytes!("assets/icons/pixel/ui/pin.svg")),
    ("ui/play", include_bytes!("assets/icons/pixel/ui/play.svg")),
    ("ui/plus", include_bytes!("assets/icons/pixel/ui/plus.svg")),
    ("ui/refresh-cw", include_bytes!("assets/icons/pixel/ui/refresh-cw.svg")),
    ("ui/repeat", include_bytes!("assets/icons/pixel/ui/repeat.svg")),
    ("ui/rotate-ccw", include_bytes!("assets/icons/pixel/ui/rotate-ccw.svg")),
    ("ui/save", include_bytes!("assets/icons/pixel/ui/save.svg")),
    ("ui/search", include_bytes!("assets/icons/pixel/ui/search.svg")),
    ("ui/settings", include_bytes!("assets/icons/pixel/ui/settings.svg")),
    ("ui/sliders", include_bytes!("assets/icons/pixel/ui/sliders.svg")),
    ("ui/split_down", include_bytes!("assets/icons/pixel/ui/split_down.svg")),
    ("ui/split_right", include_bytes!("assets/icons/pixel/ui/split_right.svg")),
    ("ui/structure", include_bytes!("assets/icons/pixel/ui/structure.svg")),
    ("ui/sun", include_bytes!("assets/icons/pixel/ui/sun.svg")),
    ("ui/terminal", include_bytes!("assets/icons/pixel/ui/terminal.svg")),
    ("ui/text", include_bytes!("assets/icons/pixel/ui/text.svg")),
    ("ui/trash", include_bytes!("assets/icons/pixel/ui/trash.svg")),
    ("ui/viewer-image", include_bytes!("assets/icons/pixel/ui/viewer-image.svg")),
    ("ui/volume-off", include_bytes!("assets/icons/pixel/ui/volume-off.svg")),
    ("ui/volume", include_bytes!("assets/icons/pixel/ui/volume.svg")),
    ("ui/waveform", include_bytes!("assets/icons/pixel/ui/waveform.svg")),
    ("ui/wrench", include_bytes!("assets/icons/pixel/ui/wrench.svg")),
];

pub fn install(app: &mut App) {
    app.register_icon_pack(IconTier::App, IconPack::embedded("pixelarticons", PACK));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_icon_pack_is_valid() {
        bedtime::ui::icons::validate_pack(PACK);
    }

    #[test]
    fn pixel_icon_pack_covers_all_ui_and_bed_icons() {
        let keys: std::collections::BTreeSet<&str> = PACK.iter().map(|(k, _)| *k).collect();
        for icon in bedtime::ui::icons::ALL {
            assert!(keys.contains(icon.as_str()), "missing pixel icon for {icon}");
        }
        for &(key, _) in crate::titlebar::icons::PACK {
            assert!(keys.contains(key), "missing pixel icon for {key}");
        }
    }
}
