//! The app's own keys, which work while the keyboard is in a page. Each platform
//! sees them before the page does, so no script can swallow one or make one up.

/// What the user asked the app for with a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    ZoomIn,
    ZoomOut,
    ZoomReset,
    NewAgent,
    /// F6: the keyboard goes back to the app.
    Leave,
}

/// A key pressed in a page: the character it types, or `None` for F6.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pressed {
    pub(crate) character: Option<char>,
    /// Control, or Command on a Mac: the app takes either on every system.
    pub(crate) command: bool,
    pub(crate) alt: bool,
    pub(crate) shift: bool,
}

/// As the app reads the same keys itself: `zoomIntentFromKey` in
/// `desktop/src/lib/zoom.ts` and `isNewAgentShortcut` in `newAgent.ts`.
pub(crate) fn shortcut(key: Pressed) -> Option<Shortcut> {
    let Some(character) = key.character else {
        return (!key.command && !key.alt && !key.shift).then_some(Shortcut::Leave);
    };
    if !key.command || key.alt {
        return None;
    }
    match character {
        '=' | '+' => Some(Shortcut::ZoomIn),
        '-' | '_' => Some(Shortcut::ZoomOut),
        '0' => Some(Shortcut::ZoomReset),
        'n' | 'N' if !key.shift => Some(Shortcut::NewAgent),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(character: char, [command, alt, shift]: [bool; 3]) -> Option<Shortcut> {
        shortcut(Pressed {
            character: Some(character),
            command,
            alt,
            shift,
        })
    }

    #[test]
    fn the_apps_keys_are_taken_and_a_pages_own_are_not() {
        const HELD: [bool; 3] = [true, false, false];
        for (character, is) in [
            ('=', Shortcut::ZoomIn),
            ('+', Shortcut::ZoomIn),
            ('-', Shortcut::ZoomOut),
            ('_', Shortcut::ZoomOut),
            ('0', Shortcut::ZoomReset),
            ('n', Shortcut::NewAgent),
            ('N', Shortcut::NewAgent),
        ] {
            assert_eq!(pressed(character, HELD), Some(is), "{character}");
            assert_eq!(pressed(character, [false; 3]), None, "{character} alone");
            assert_eq!(pressed(character, [true, true, false]), None, "with Alt");
        }
        assert_eq!(pressed('N', [true, false, true]), None);
        for character in ['c', 'v', 'a', 'x', '1'] {
            assert_eq!(pressed(character, HELD), None, "{character}");
        }
    }

    #[test]
    fn f6_alone_leaves_the_page() {
        let f6 = |command| Pressed {
            character: None,
            command,
            alt: false,
            shift: false,
        };
        assert_eq!(shortcut(f6(false)), Some(Shortcut::Leave));
        assert_eq!(shortcut(f6(true)), None);
    }
}
