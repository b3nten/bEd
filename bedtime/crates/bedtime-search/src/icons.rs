//! The search panel's own artwork, alongside the core `bedtime-ui` icons.

bedtime_ui::define_icons! {
    prefix: "search",
    dir: "../assets/icons",
    pub REPLACE => "replace",
    pub REPLACE_ALL => "replace-all",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_valid() {
        bedtime_ui::icons::validate_pack(PACK);
    }
}
