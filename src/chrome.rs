//! Window chrome from the desktop, not from the feature set.
//!
//! Windows and macOS keep the title bar the app already draws. Linux follows
//! [`crate::design::detect_desktop`]: GNOME puts the tools in one header bar
//! and the menus behind a hamburger; KDE keeps a title bar, then a menu bar,
//! then a toolbar. The status bar stays on every desktop.

use crate::design::Desktop;

/// Which caption buttons the title area shows, left to right as drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caption {
    Minimize,
    Maximize,
    Close,
}

/// Where the application menus live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuPlace {
    /// Inside the 40-point title bar.
    TitleBar,
    /// No menu bar. The hamburger above the sidebar holds every menu.
    Hamburger,
    /// A bar under the title bar.
    BelowTitle,
}

/// Where the path, search, view, and AI controls live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolPlace {
    /// Under the tab strip, the Windows layout.
    UnderTabs,
    /// Inside the single GNOME header bar.
    HeaderBar,
    /// One toolbar row under the KDE menu bar.
    ToolbarRow,
}

/// The chrome one desktop draws. Features do not change with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub captions: &'static [Caption],
    pub menu: MenuPlace,
    pub tools: ToolPlace,
    /// Settings sits at the bottom of the sidebar on Windows and KDE.
    /// GNOME keeps it inside the hamburger.
    pub settings_in_sidebar: bool,
    /// The 28-point bar at the bottom of the window. GNOME keeps it.
    pub status_bar: bool,
    /// Sidebar heading. KDE calls the list Places.
    pub places: bool,
}

const WINDOWS_CAPTIONS: &[Caption] = &[Caption::Minimize, Caption::Maximize, Caption::Close];
const GNOME_CAPTIONS: &[Caption] = &[Caption::Close];
const KDE_CAPTIONS: &[Caption] = &[Caption::Minimize, Caption::Maximize, Caption::Close];

/// Chrome for `desktop`. Pure: the same desktop always draws the same chrome.
pub fn layout(desktop: Desktop) -> Layout {
    match desktop {
        Desktop::Windows => Layout {
            captions: WINDOWS_CAPTIONS,
            menu: MenuPlace::TitleBar,
            tools: ToolPlace::UnderTabs,
            settings_in_sidebar: true,
            status_bar: true,
            places: false,
        },
        Desktop::Gnome => Layout {
            captions: GNOME_CAPTIONS,
            menu: MenuPlace::Hamburger,
            tools: ToolPlace::HeaderBar,
            settings_in_sidebar: false,
            status_bar: true,
            places: false,
        },
        Desktop::Kde => Layout {
            captions: KDE_CAPTIONS,
            menu: MenuPlace::BelowTitle,
            tools: ToolPlace::ToolbarRow,
            settings_in_sidebar: true,
            status_bar: true,
            places: true,
        },
    }
}

#[cfg(test)]
thread_local! {
    static TEST_DESKTOP: std::cell::Cell<Option<Desktop>> = const { std::cell::Cell::new(None) };
}

/// Tests that need a desktop chrome set it here. `None` restores the default.
/// The choice stays on this thread, so another test keeps the Windows chrome.
#[cfg(test)]
pub fn set_test_desktop(desktop: Option<Desktop>) {
    TEST_DESKTOP.with(|slot| slot.set(desktop));
}

/// Holds the forced desktop until the guard is dropped.
#[cfg(test)]
pub fn hold_test_desktop(desktop: Desktop) -> TestDesktopGuard {
    set_test_desktop(Some(desktop));
    TestDesktopGuard
}

#[cfg(test)]
pub struct TestDesktopGuard;

#[cfg(test)]
impl Drop for TestDesktopGuard {
    fn drop(&mut self) {
        set_test_desktop(None);
    }
}

/// Chrome for the desktop this process is running on.
///
/// Unit tests keep the Windows chrome unless a test asks for another desktop,
/// so existing menu and caption checks stay on the layout they were written for.
pub fn current() -> Layout {
    #[cfg(test)]
    {
        let forced = TEST_DESKTOP.with(|slot| slot.get());
        layout(forced.unwrap_or(Desktop::Windows))
    }
    #[cfg(not(test))]
    layout(crate::design::detect_desktop())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_desktop_keeps_its_buttons_menu_and_status_bar() {
        let windows = layout(Desktop::Windows);
        assert_eq!(
            windows.captions,
            &[Caption::Minimize, Caption::Maximize, Caption::Close]
        );
        assert_eq!(windows.menu, MenuPlace::TitleBar);
        assert_eq!(windows.tools, ToolPlace::UnderTabs);
        assert!(windows.settings_in_sidebar);
        assert!(windows.status_bar);
        assert!(!windows.places);

        let gnome = layout(Desktop::Gnome);
        assert_eq!(gnome.captions, &[Caption::Close]);
        assert_eq!(gnome.menu, MenuPlace::Hamburger);
        assert_eq!(gnome.tools, ToolPlace::HeaderBar);
        assert!(!gnome.settings_in_sidebar);
        assert!(gnome.status_bar, "GNOME keeps the status bar");
        assert!(!gnome.places);

        let kde = layout(Desktop::Kde);
        assert_eq!(
            kde.captions,
            &[Caption::Minimize, Caption::Maximize, Caption::Close]
        );
        assert_eq!(kde.menu, MenuPlace::BelowTitle);
        assert_eq!(kde.tools, ToolPlace::ToolbarRow);
        assert!(kde.settings_in_sidebar);
        assert!(kde.status_bar);
        assert!(kde.places);
    }

    #[test]
    fn a_test_can_ask_for_gnome_chrome() {
        set_test_desktop(Some(Desktop::Gnome));
        assert_eq!(current().menu, MenuPlace::Hamburger);
        set_test_desktop(None);
        assert_eq!(current().menu, MenuPlace::TitleBar);
    }

    #[test]
    fn gnome_hamburger_is_where_settings_live() {
        let gnome = layout(Desktop::Gnome);
        assert_eq!(gnome.menu, MenuPlace::Hamburger);
        assert!(!gnome.settings_in_sidebar);
    }
}
