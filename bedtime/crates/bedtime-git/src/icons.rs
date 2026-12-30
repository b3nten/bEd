//! The Git panel's own artwork, alongside the core `bedtime-ui` icons.

bedtime_ui::define_icons! {
    prefix: "git",
    dir: "../assets/icons",
    pub PULL => "arrow-down-to-line",
    pub PUSH => "arrow-up-from-line",
    pub FETCH => "cloud-download",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_valid() {
        bedtime_ui::icons::validate_pack(PACK);
    }
}
