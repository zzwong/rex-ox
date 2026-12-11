//! Ghostty theme files the app carries, so a desktop without Ghostty still
//! has a choice of themes. `assets/themes/SOURCES.md` records where each file
//! comes from and its licence.

/// Each theme's name and file, in the order the files' sources list them.
pub(super) const THEMES: [(&str, &str); 28] = [
    ("Catppuccin Latte", include_str!("../../assets/themes/Catppuccin Latte")),
    ("Catppuccin Frappe", include_str!("../../assets/themes/Catppuccin Frappe")),
    ("Catppuccin Macchiato", include_str!("../../assets/themes/Catppuccin Macchiato")),
    ("Catppuccin Mocha", include_str!("../../assets/themes/Catppuccin Mocha")),
    ("GitHub Light Default", include_str!("../../assets/themes/GitHub Light Default")),
    ("GitHub Dark Default", include_str!("../../assets/themes/GitHub Dark Default")),
    ("GitHub Light High Contrast", include_str!("../../assets/themes/GitHub Light High Contrast")),
    ("GitHub Dark High Contrast", include_str!("../../assets/themes/GitHub Dark High Contrast")),
    ("Gruvbox Light", include_str!("../../assets/themes/Gruvbox Light")),
    ("Gruvbox Dark", include_str!("../../assets/themes/Gruvbox Dark")),
    ("Nord Light", include_str!("../../assets/themes/Nord Light")),
    ("Nord", include_str!("../../assets/themes/Nord")),
    ("Rose Pine Dawn", include_str!("../../assets/themes/Rose Pine Dawn")),
    ("Rose Pine Moon", include_str!("../../assets/themes/Rose Pine Moon")),
    ("Rose Pine", include_str!("../../assets/themes/Rose Pine")),
    ("TokyoNight Day", include_str!("../../assets/themes/TokyoNight Day")),
    ("TokyoNight Storm", include_str!("../../assets/themes/TokyoNight Storm")),
    ("TokyoNight Night", include_str!("../../assets/themes/TokyoNight Night")),
    ("One Half Light", include_str!("../../assets/themes/One Half Light")),
    ("One Half Dark", include_str!("../../assets/themes/One Half Dark")),
    ("Everforest Light Med", include_str!("../../assets/themes/Everforest Light Med")),
    ("Everforest Dark Hard", include_str!("../../assets/themes/Everforest Dark Hard")),
    ("Kanagawa Wave", include_str!("../../assets/themes/Kanagawa Wave")),
    ("Kanagawa Dragon", include_str!("../../assets/themes/Kanagawa Dragon")),
    ("Tomorrow", include_str!("../../assets/themes/Tomorrow")),
    ("Tomorrow Night", include_str!("../../assets/themes/Tomorrow Night")),
    ("Selenized Light", include_str!("../../assets/themes/Selenized Light")),
    ("Selenized Dark", include_str!("../../assets/themes/Selenized Dark")),
];

/// The text of the bundled theme with this name.
pub(super) fn text(name: &str) -> Option<&'static str> {
    THEMES.iter().find(|(theme, _)| *theme == name).map(|(_, text)| *text)
}
