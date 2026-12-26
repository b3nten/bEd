use bedtime::workbench::appearance::ThemesPlugin;

macro_rules! themes {
    ($($id:literal),+ $(,)?) => {
        &[$(($id, include_str!(concat!("themes/", $id, ".ron")))),+]
    };
}

pub fn plugin() -> ThemesPlugin {
    ThemesPlugin {
        folder: Some("themes".into()),
        default: "everforest-dark-medium",
        shipped: themes![
            "carbon",
            "catppuccin-frappe",
            "catppuccin-latte",
            "catppuccin-macchiato",
            "catppuccin-mocha",
            "everforest-dark-hard",
            "everforest-dark-medium",
            "everforest-dark-soft",
            "everforest-light-hard",
            "everforest-light-medium",
            "everforest-light-soft",
            "oxocarbon-dark",
            "oxocarbon-light",
            "rose-pine",
            "rose-pine-dawn",
            "rose-pine-moon",
            "slash",
            "solarized-light",
            "synthwave-84",
            "tokyo",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn shipped_themes_are_valid_and_distinct() {
        let themes = plugin();
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for &(id, text) in themes.shipped {
            let theme = bedtime_ui::Theme::from_ron(text).unwrap();
            assert!(ids.insert(id));
            assert!(names.insert(theme.name));
        }
        assert_eq!(ids.len(), 20);
        assert!(ids.contains(themes.default));
    }
}
