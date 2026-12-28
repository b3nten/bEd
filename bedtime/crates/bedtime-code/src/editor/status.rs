//! The editor in the status bar (`add_panel_status::<EditorPanel>`): the
//! text's language.
use super::EditorPanel;
use bedtime_ui::BuiltinIcon;
use bedtime_workbench::status::PanelStatus;
use bevy::prelude::*;

/// The status bar item for an editor panel.
pub fn item(world: &World, panel: Entity, status: &mut PanelStatus) {
    let Some(editor) = world.get::<EditorPanel>(panel) else {
        return;
    };
    let item = status.item(BuiltinIcon::Code);
    item.text(language_label(editor.view.language));
}

/// How a language id (`bedtime_syntax::LANGUAGES`) reads; no language is
/// plain text.
fn language_label(language: Option<&str>) -> &str {
    let Some(language) = language else {
        return "Plain Text";
    };
    match language {
        "rust" => "Rust",
        "c" => "C",
        "cpp" => "C++",
        "c-sharp" => "C#",
        "java" => "Java",
        "go" => "Go",
        "swift" => "Swift",
        "kotlin" => "Kotlin",
        "dart" => "Dart",
        "python" => "Python",
        "ruby" => "Ruby",
        "php" => "PHP",
        "lua" => "Lua",
        "bash" => "Shell",
        "powershell" => "PowerShell",
        "javascript" => "JavaScript",
        "typescript" => "TypeScript",
        "tsx" => "TSX",
        "html" => "HTML",
        "css" => "CSS",
        "json" => "JSON",
        "yaml" => "YAML",
        "toml" => "TOML",
        "xml" => "XML",
        "markdown" => "Markdown",
        "sql" => "SQL",
        "dockerfile" => "Dockerfile",
        "cmake" => "CMake",
        "make" => "Makefile",
        "hcl" => "HCL",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_read_as_names() {
        assert_eq!(language_label(Some("c-sharp")), "C#");
        assert_eq!(language_label(None), "Plain Text");
        for &language in bedtime_syntax::LANGUAGES {
            assert_ne!(
                language_label(Some(language)),
                language,
                "{language} has a label"
            );
        }
    }
}
