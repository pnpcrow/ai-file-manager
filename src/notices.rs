//! Open-source notices: the third-party assets the program ships, with their licence
//! texts compiled in, for the in-app notices window and `THIRD_PARTY_NOTICES.md`.

/// One shipped third-party asset and its licence.
pub struct Notice {
    pub name: &'static str,
    pub copyright: &'static str,
    pub license: &'static str,
    pub url: &'static str,
    /// The full licence text, as shipped in `assets/`.
    pub text: &'static str,
}

/// The repository's notices file, compiled in so a test keeps it and the window in step.
pub const NOTICES_FILE: &str = include_str!("../THIRD_PARTY_NOTICES.md");

const EGUI_FONT_TEXTS: &str = concat!(
    "Hack\n\n",
    include_str!("../assets/licenses/egui_default_fonts/Hack-Regular.txt"),
    "\n\nUbuntu Light\n\n",
    include_str!("../assets/licenses/egui_default_fonts/UFL.txt"),
    "\n\nNoto Emoji\n\n",
    include_str!("../assets/licenses/egui_default_fonts/OFL.txt"),
    "\n\nemoji-icon-font\n\n",
    include_str!("../assets/licenses/egui_default_fonts/emoji-icon-font-mit-license.txt"),
);

/// In this order; `I18n::notices_used_for` names what each one is used for.
pub const NOTICES: &[Notice] = &[
    Notice {
        name: "Pretendard 1.3.9",
        copyright: "Copyright (c) 2021, Kil Hyung-jin, with Reserved Font Name Pretendard",
        license: "SIL Open Font License 1.1",
        url: "https://github.com/orioncactus/pretendard",
        text: include_str!("../assets/fonts/OFL.txt"),
    },
    Notice {
        name: "Lucide 1.66.0",
        copyright: "Copyright (c) 2026 Lucide Icons and Contributors; Feather icons (c) 2013-present Cole Bemis",
        license: "ISC License; MIT License for icons derived from Feather",
        url: "https://lucide.dev",
        text: include_str!("../assets/icons/lucide/LICENSE"),
    },
    Notice {
        name: "egui default fonts",
        copyright: "Hack (c) 2018 Source Foundry Authors, Bitstream Vera (c) 2003 Bitstream, Inc.; Ubuntu Light; Noto Emoji; emoji-icon-font (c) 2014 John Slegers",
        license: "MIT, Bitstream Vera License, Ubuntu Font Licence 1.0, SIL OFL 1.1",
        url: "https://github.com/emilk/egui",
        text: EGUI_FONT_TEXTS,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_notice_carries_its_licence_text() {
        let wants = [
            (
                "Pretendard",
                [
                    "SIL OPEN FONT LICENSE Version 1.1",
                    "Reserved Font Name Pretendard",
                ],
            ),
            ("Lucide", ["ISC License", "Cole Bemis"]),
            ("egui", ["BITSTREAM VERA LICENSE", "UBUNTU FONT LICENCE"]),
        ];
        assert_eq!(NOTICES.len(), wants.len());
        for (notice, (name, phrases)) in NOTICES.iter().zip(wants) {
            assert!(notice.name.starts_with(name), "{}", notice.name);
            for phrase in phrases {
                assert!(notice.text.contains(phrase), "{name}: missing {phrase}");
            }
        }
    }

    #[test]
    fn the_notices_file_names_every_shipped_asset_and_licence_file() {
        for needle in [
            "Pretendard",
            "assets/fonts/OFL.txt",
            "Lucide",
            "assets/icons/lucide/LICENSE",
            "Feather",
            "assets/licenses/egui_default_fonts/",
            "original artwork",
            &format!("{} SVG icons", crate::lucide::ICONS.len()),
        ] {
            assert!(
                NOTICES_FILE.contains(needle),
                "THIRD_PARTY_NOTICES.md lacks {needle}"
            );
        }
    }

    #[test]
    fn the_notices_file_lists_exactly_the_feather_icons_we_ship() {
        let licence = include_str!("../assets/icons/lucide/LICENSE");
        let feather = licence
            .split("derived from the Feather project:")
            .nth(1)
            .and_then(|s| s.split("The MIT License").next())
            .unwrap_or_default();
        let feather: Vec<&str> = feather.split(',').map(str::trim).collect();
        let shipped: Vec<&str> = crate::lucide::ICONS
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| feather.contains(name))
            .collect();
        let listed = NOTICES_FILE
            .split("Cole Bemis:")
            .nth(1)
            .and_then(|s| s.split("\n- Full text").next())
            .unwrap_or_default();
        let listed: Vec<String> = listed
            .split(',')
            .map(|s| {
                s.split_whitespace()
                    .collect::<String>()
                    .trim_end_matches('.')
                    .to_string()
            })
            .collect();
        let mut shipped: Vec<String> = shipped.iter().map(|s| s.to_string()).collect();
        shipped.sort();
        let mut listed_sorted = listed.clone();
        listed_sorted.sort();
        assert_eq!(listed_sorted, shipped);
    }
}
