//! The audio player's own artwork, alongside the core `bedtime-ui` icons.

bedtime_ui::define_icons! {
    prefix: "audio",
    dir: "../assets/icons",
    pub SPECTRUM => "spectrum",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_valid() {
        bedtime_ui::icons::validate_pack(PACK);
    }
}
