//! Decisions from design v1.2.1 that have to stay the same on every screen:
//! which delete button is the default, and the order of the two buttons.
//!
//! The desktop comes from `XDG_CURRENT_DESKTOP` on Linux. Windows is Windows.
//! macOS is not in the spec, so it uses the Windows order. A Linux desktop the
//! spec does not name uses the GNOME order.

/// Which desktop the delete dialog follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desktop {
    Windows,
    Gnome,
    Kde,
}

/// Trash asks before sending. Permanent asks before a delete that cannot
/// come back (Shift+Delete, or a volume with no trash).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeletePrompt {
    Trash,
    Permanent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogButton {
    Confirm,
    Cancel,
}

/// What Enter presses. [`DefaultButton::None`] means Enter does nothing.
/// Escape still cancels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultButton {
    Confirm,
    Cancel,
    None,
}

/// The desktop this process should follow.
pub fn detect_desktop() -> Desktop {
    #[cfg(windows)]
    {
        Desktop::Windows
    }
    #[cfg(target_os = "macos")]
    {
        Desktop::Windows
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        desktop_from_xdg(&std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default())
    }
}

/// `XDG_CURRENT_DESKTOP` is a colon-separated list. KDE or Plasma in any
/// part is KDE. Anything else, including an empty value, is GNOME.
pub fn desktop_from_xdg(raw: &str) -> Desktop {
    let kde = raw.split([':', ';']).any(|part| {
        let part = part.trim().to_ascii_lowercase();
        part.contains("kde") || part.contains("plasma")
    });
    if kde {
        Desktop::Kde
    } else {
        Desktop::Gnome
    }
}

/// Left to right. KDE keeps Cancel at the right, the same as Windows.
pub fn button_order(desktop: Desktop) -> [DialogButton; 2] {
    match desktop {
        Desktop::Windows | Desktop::Kde => [DialogButton::Confirm, DialogButton::Cancel],
        Desktop::Gnome => [DialogButton::Cancel, DialogButton::Confirm],
    }
}

pub fn default_button(kind: DeletePrompt, desktop: Desktop) -> DefaultButton {
    match kind {
        DeletePrompt::Trash => DefaultButton::Confirm,
        DeletePrompt::Permanent => match desktop {
            Desktop::Kde => DefaultButton::Cancel,
            Desktop::Windows | Desktop::Gnome => DefaultButton::None,
        },
    }
}

/// What Enter does. `None` means the key is ignored.
pub fn enter_action(kind: DeletePrompt, desktop: Desktop) -> Option<DialogButton> {
    match default_button(kind, desktop) {
        DefaultButton::Confirm => Some(DialogButton::Confirm),
        DefaultButton::Cancel => Some(DialogButton::Cancel),
        DefaultButton::None => None,
    }
}

/// The delete sentence replaces the counts only while it is still the status
/// and the window is still on the same folder.
pub fn notice_still_shown(notice: Option<&str>, status: &str, same_folder: bool) -> bool {
    same_folder && notice.is_some_and(|line| line == status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_enter_confirms_on_every_desktop() {
        for desktop in [Desktop::Windows, Desktop::Gnome, Desktop::Kde] {
            assert_eq!(
                enter_action(DeletePrompt::Trash, desktop),
                Some(DialogButton::Confirm),
                "{desktop:?}"
            );
        }
    }

    #[test]
    fn permanent_enter_does_nothing_except_on_kde() {
        assert_eq!(
            enter_action(DeletePrompt::Permanent, Desktop::Windows),
            None
        );
        assert_eq!(enter_action(DeletePrompt::Permanent, Desktop::Gnome), None);
        assert_eq!(
            enter_action(DeletePrompt::Permanent, Desktop::Kde),
            Some(DialogButton::Cancel)
        );
    }

    #[test]
    fn gnome_puts_cancel_first_and_kde_puts_it_last() {
        assert_eq!(
            button_order(Desktop::Gnome),
            [DialogButton::Cancel, DialogButton::Confirm]
        );
        assert_eq!(
            button_order(Desktop::Kde),
            [DialogButton::Confirm, DialogButton::Cancel]
        );
        assert_eq!(button_order(Desktop::Windows), button_order(Desktop::Kde));
    }

    #[test]
    fn xdg_names_kde_and_treats_the_rest_as_gnome() {
        assert_eq!(desktop_from_xdg("KDE"), Desktop::Kde);
        assert_eq!(desktop_from_xdg("ubuntu:GNOME"), Desktop::Gnome);
        assert_eq!(desktop_from_xdg("plasma"), Desktop::Kde);
        assert_eq!(desktop_from_xdg(""), Desktop::Gnome);
        assert_eq!(desktop_from_xdg("X-Cinnamon"), Desktop::Gnome);
    }

    #[test]
    fn the_notice_stays_only_on_the_same_folder_and_status() {
        assert!(notice_still_shown(Some("sent"), "sent", true));
        assert!(!notice_still_shown(Some("sent"), "sent", false));
        assert!(!notice_still_shown(Some("sent"), "other", true));
        assert!(!notice_still_shown(None, "sent", true));
    }
}
