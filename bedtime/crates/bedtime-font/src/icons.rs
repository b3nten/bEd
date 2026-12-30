//! The font viewer's own artwork, alongside the core `bedtime-ui` icons.

bedtime_ui::define_icons! {
    prefix: "font",
    dir: "../assets/icons",
    pub GRID => "grid",
    pub TYPE => "type",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_valid() {
        bedtime_ui::icons::validate_pack(PACK);
    }
}
