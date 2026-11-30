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

/// Every Rust crate linked into the program, with its full licence texts; written by
/// `scripts/gen-rust-licenses.py`. Compiled in so a single-file build still carries it.
pub const RUST_LICENSES: &str = include_str!("../THIRD_PARTY_LICENSES_RUST.txt");
pub const RUST_LICENSES_FILE: &str = "THIRD_PARTY_LICENSES_RUST.txt";

/// The crate count from the header of [`RUST_LICENSES`].
pub fn rust_crate_count() -> usize {
    RUST_LICENSES
        .lines()
        .find_map(|line| line.strip_prefix("Crates: "))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0)
}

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
    Notice {
        name: "FFmpeg n8.1.3-27-g8dca1586f4",
        copyright: "FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project",
        license: "GNU Lesser General Public License, version 3 (LGPL-3.0-or-later)",
        url: "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/tag/autobuild-2026-10-31-12-59",
        text: concat!(
            include_str!("../assets/licenses/ffmpeg/NOTICE"),
            "\n\n",
            include_str!("../assets/licenses/ffmpeg/LICENSE.txt"),
        ),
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
            (
                "FFmpeg",
                ["GNU LESSER GENERAL PUBLIC LICENSE", "Version 3"],
            ),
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
    fn the_rust_licence_file_was_generated_from_this_cargo_lock() {
        use sha2::{Digest, Sha256};
        let lock = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.lock"))
            .expect("Cargo.lock")
            .replace("\r\n", "\n");
        let digest: String = Sha256::digest(lock.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(
            RUST_LICENSES.contains(&format!("Cargo.lock sha256 {digest}")),
            "{RUST_LICENSES_FILE} is out of date: run python3 scripts/gen-rust-licenses.py"
        );
    }

    #[test]
    fn the_rust_licence_file_lists_and_licenses_every_crate() {
        let listed: Vec<&str> = RUST_LICENSES
            .split("\n\n")
            .find(|block| block.starts_with("- "))
            .unwrap_or_default()
            .lines()
            .collect();
        assert!(listed.len() > 100, "only {} crates listed", listed.len());
        assert_eq!(rust_crate_count(), listed.len());
        for line in listed {
            let name_ver: Vec<&str> = line[2..].split([' ', ':']).take(2).collect();
            let heading = format!("\n{} {}\n=", name_ver[0], name_ver[1]);
            let section = RUST_LICENSES
                .split_once(&heading)
                .map(|(_, rest)| rest.split("\n\n=====").next().unwrap_or_default())
                .unwrap_or_else(|| panic!("no section for {line}"));
            assert!(section.contains("\n--- "), "no licence text for {line}");
        }
        let standard = RUST_LICENSES
            .split("\n\n=====")
            .filter(|s| s.contains(": SPDX standard text ---"));
        for section in standard {
            assert!(
                section.contains(
                    "Note: the package has no licence file, so the SPDX standard text is included"
                ),
                "standard text without the note: {}",
                section.lines().nth(1).unwrap_or_default()
            );
        }
        for text in [
            "Apache License",
            "Permission is hereby granted",
            "Mozilla Public License",
        ] {
            assert!(RUST_LICENSES.contains(text), "missing {text}");
        }
    }

    #[test]
    fn the_notices_file_points_to_the_rust_licences_and_names_copyleft_crates() {
        assert!(NOTICES_FILE.contains(RUST_LICENSES_FILE));
        let copyleft = RUST_LICENSES
            .split("Copyleft-licensed crates")
            .nth(1)
            .and_then(|s| s.split("\n\n").next())
            .unwrap_or_default();
        for line in copyleft.lines().filter(|l| l.starts_with("- ")) {
            let (name_ver, licence) = line[2..].split_once(" (").unwrap_or_default();
            if licence.starts_with("MPL-2.0") {
                let section = RUST_LICENSES
                    .split_once(&format!("\n{name_ver}\n="))
                    .map(|(_, rest)| rest.split("\n\n=====").next().unwrap_or_default())
                    .unwrap_or_default();
                for phrase in [
                    "Mozilla Public License Version 2.0",
                    "10.4. Distributing",
                    "Exhibit B",
                ] {
                    assert!(
                        section.contains(phrase),
                        "{name_ver}: MPL text lacks {phrase}"
                    );
                }
            }
            assert!(
                NOTICES_FILE.contains(name_ver),
                "THIRD_PARTY_NOTICES.md does not mention copyleft crate {name_ver}"
            );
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
            "assets/licenses/ffmpeg/LICENSE.txt",
            "assets/licenses/ffmpeg/NOTICE",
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
