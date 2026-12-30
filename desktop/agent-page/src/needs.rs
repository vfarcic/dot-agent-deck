//! What a macOS must have before a page with scripts is opened on it.

/// What this system answered to. Everything but the proxy is private API.
#[derive(Clone, Copy)]
pub(crate) struct Has {
    /// A proxy for one view, which came with macOS 14.
    pub(crate) proxy: bool,
    /// Ending a page's process.
    pub(crate) end_process: bool,
    /// Naming a page's process, to measure it.
    pub(crate) process_id: bool,
    /// Turning off connections ahead of a request.
    pub(crate) preconnect: bool,
    /// Turning off WebRTC.
    pub(crate) webrtc: bool,
}

/// Why no page with scripts is opened here, for the app to show.
pub(crate) fn refusal(has: Has) -> Option<&'static str> {
    if !has.proxy {
        Some(
            "This page has scripts. DOT Deck shows pages with scripts on macOS 14 or later, \
             because older versions cannot keep them off the network.",
        )
    } else if !has.preconnect || !has.webrtc {
        Some(
            "This page has scripts, and DOT Deck cannot keep them off the network on this version \
             of macOS.",
        )
    } else if !has.end_process || !has.process_id {
        Some(
            "This page has scripts, and DOT Deck cannot stop a page that hangs on this version of \
             macOS.",
        )
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Has = Has {
        proxy: true,
        end_process: true,
        process_id: true,
        preconnect: true,
        webrtc: true,
    };

    #[test]
    fn a_page_is_refused_where_anything_is_missing() {
        assert_eq!(refusal(ALL), None);
        type Take = fn(&mut Has);
        let without: [(Take, &str); 5] = [
            (|has| has.proxy = false, "macOS 14 or later"),
            (|has| has.preconnect = false, "off the network"),
            (|has| has.webrtc = false, "off the network"),
            (|has| has.end_process = false, "cannot stop"),
            (|has| has.process_id = false, "cannot stop"),
        ];
        for (take, why) in without {
            let mut has = ALL;
            take(&mut has);
            assert!(refusal(has).is_some_and(|text| text.contains(why)), "{why}");
        }
    }

    #[test]
    fn a_macos_before_14_is_told_which_one_it_needs() {
        let macos_13 = Has {
            proxy: false,
            ..ALL
        };
        assert!(refusal(macos_13).unwrap().contains("macOS 14 or later"));
    }
}
