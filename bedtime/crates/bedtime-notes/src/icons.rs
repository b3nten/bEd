//! The notes panel's own artwork, alongside the core `bedtime-ui` icons.

bedtime_ui::define_icons! {
    prefix: "notes",
    dir: "../assets/icons",
    pub NOTEBOOK => "notebook",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_valid() {
        bedtime_ui::icons::validate_pack(PACK);
    }
}
