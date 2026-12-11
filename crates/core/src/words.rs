//! Sentences that more than one window says: the nook's own notices (main process) and the
//! Settings window (UI process) build them here, so they always read the same.

use crate::model::NookKind;

/// The "Delete nook…" question's title (0.1.4's `DeleteNook`).
pub fn delete_title(title: &str) -> String {
    format!("Delete \u{201C}{title}\u{201D}?")
}

/// The "Delete nook…" question's words: what happens to what the nook shows.
pub fn delete_body(kind: NookKind, items: usize) -> String {
    if kind == NookKind::Folder {
        "The folder itself and everything in it stay exactly where they are.".to_owned()
    } else if items == 0 {
        "It's empty.".to_owned()
    } else {
        format!(
            "Its {items} item{} go back on your desktop.",
            if items == 1 { "" } else { "s" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_words() {
        assert_eq!(delete_title("Work"), "Delete \u{201C}Work\u{201D}?");
        assert_eq!(delete_body(NookKind::Group, 0), "It's empty.");
        assert_eq!(
            delete_body(NookKind::Group, 1),
            "Its 1 item go back on your desktop."
        );
        assert_eq!(
            delete_body(NookKind::Group, 3),
            "Its 3 items go back on your desktop."
        );
        assert_eq!(
            delete_body(NookKind::Folder, 9),
            "The folder itself and everything in it stay exactly where they are."
        );
    }
}
