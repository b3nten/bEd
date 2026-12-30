//! Embedded monochrome SVG icons for code panels (`code/*`): the outline
//! symbols Structure, the breadcrumbs and Go to Symbol show.
bedtime_ui::define_icons! {
    prefix: "code",
    dir: "../assets/icons",
    pub SYMBOL_ELEMENT => "symbol-element",
    pub SYMBOL_FUNCTION => "symbol-function",
    pub SYMBOL_INTERFACE => "symbol-interface",
    pub SYMBOL_MACRO => "symbol-macro",
    pub SYMBOL_MODULE => "symbol-module",
    pub SYMBOL_RULE => "symbol-rule",
    pub SYMBOL_SECTION => "symbol-section",
    pub SYMBOL_VARIABLE => "symbol-variable",
    pub SYMBOL_VARIANT => "symbol-variant",
}

#[cfg(test)]
mod tests {
    use super::PACK;

    #[test]
    fn pack_icons_are_valid_svgs() {
        bedtime_ui::icons::validate_pack(PACK);
    }
}
