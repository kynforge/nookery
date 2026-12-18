//! Auto-sort rules: a group nook can collect new desktop files by name as well as by kind.
//!
//! A rule is one of three things, always ignoring case:
//! - an extension, `.pdf`: files whose name ends in it;
//! - a pattern with `*` (any run of characters) or `?` (any one character), `Screenshot*.png`:
//!   files whose whole name matches it;
//! - a plain word, `invoice`: files whose name holds it.
//!
//! Rules come before Keep tidy's kinds: a new file goes to the first nook (in layout order)
//! with a rule that matches it, and only if none does, to the nook that collects its kind.

use crate::model::{Layout, Nook, NookKind};
use crate::tidy::category_of;

/// The most rules one nook keeps.
pub const MAX_RULES: usize = 16;
/// The longest rule kept, in characters.
pub const MAX_RULE_LEN: usize = 64;

/// The rules typed into a nook's page ("*.pdf, Screenshot*"): split at commas, semicolons
/// and line breaks, trimmed, without empty or repeated ones (ignoring case), each cut at
/// [`MAX_RULE_LEN`] characters, and at most [`MAX_RULES`] of them.
pub fn parse_rules(text: &str) -> Vec<String> {
    normalize_rules(text.split([',', ';', '\n', '\r']))
}

/// Rules from anywhere (the file, the UI process), brought to what [`parse_rules`] keeps.
pub fn normalize_rules<'a>(rules: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for rule in rules {
        let rule: String = rule
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_RULE_LEN)
            .collect();
        let rule = rule.trim();
        // A rule of nothing but wildcards would take every file.
        if rule.is_empty() || rule.chars().all(|c| c == '*') {
            continue;
        }
        if kept.iter().any(|k| k.to_lowercase() == rule.to_lowercase()) {
            continue;
        }
        kept.push(rule.to_owned());
        if kept.len() == MAX_RULES {
            break;
        }
    }
    kept
}

/// The rules as the page shows them: "*.pdf, Screenshot*".
pub fn rules_text(rules: &[String]) -> String {
    rules.join(", ")
}

/// Whether `rule` takes a file called `name` (its name only, not its folder).
pub fn rule_matches(rule: &str, name: &str) -> bool {
    let rule = rule.to_lowercase();
    let name = name.to_lowercase();
    if rule.contains(['*', '?']) {
        let r: Vec<char> = rule.chars().collect();
        let n: Vec<char> = name.chars().collect();
        wildcard(&r, &n)
    } else if rule.starts_with('.') {
        name.ends_with(&rule) && name.len() > rule.len()
    } else {
        name.contains(&rule)
    }
}

/// `*` and `?` matching, with one backtrack point (linear for the short names here).
fn wildcard(pattern: &[char], name: &[char]) -> bool {
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((sp, sn)) = star {
            p = sp + 1;
            n = sn + 1;
            star = Some((sp, sn + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// The file name in a full path (after the last `\` or `/`).
fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Whether one of the nook's rules takes the file at `path`.
pub fn nook_takes(nook: &Nook, path: &str) -> bool {
    nook.kind == NookKind::Group && {
        let name = file_name(path);
        nook.sort_rules.iter().any(|r| rule_matches(r, name))
    }
}

/// The nook a new desktop item goes into: the first group nook with a matching rule, else
/// the group nook that collects its kind, else none.
pub fn nook_for<'a>(layout: &'a Layout, path: &str, is_directory: bool) -> Option<&'a Nook> {
    layout
        .nooks
        .iter()
        .find(|n| nook_takes(n, path))
        .or_else(|| {
            let category = category_of(path, is_directory);
            layout
                .nooks
                .iter()
                .find(|n| n.kind == NookKind::Group && n.collects == Some(category))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_are_split_trimmed_and_deduplicated() {
        assert_eq!(
            parse_rules(" *.pdf ; Screenshot*,, .PDF\ninvoice ,*.pdf, *"),
            vec!["*.pdf", "Screenshot*", ".PDF", "invoice"]
        );
        assert!(parse_rules("  , ;").is_empty());
        let many: Vec<String> = (0..40).map(|i| format!("r{i}")).collect();
        assert_eq!(parse_rules(&many.join(",")).len(), MAX_RULES);
        assert_eq!(
            parse_rules(&"x".repeat(200))[0].chars().count(),
            MAX_RULE_LEN
        );
    }

    #[test]
    fn an_extension_matches_the_end_of_the_name() {
        assert!(rule_matches(".pdf", "Report.PDF"));
        assert!(!rule_matches(".pdf", "report.pdf.lnk"));
        assert!(!rule_matches(".pdf", ".pdf"));
    }

    #[test]
    fn a_pattern_matches_the_whole_name() {
        assert!(rule_matches(
            "Screenshot*",
            "Screenshot 2026-12-18 101500.png"
        ));
        assert!(rule_matches("*.png", "a.png"));
        assert!(!rule_matches("*.png", "a.png.txt"));
        assert!(rule_matches("img_????.jpg", "IMG_1234.JPG"));
        assert!(!rule_matches("img_????.jpg", "IMG_12345.JPG"));
        assert!(rule_matches("*report*2026*", "Q4 report final 2026.xlsx"));
    }

    #[test]
    fn a_word_matches_anywhere_in_the_name() {
        assert!(rule_matches("invoice", "Acme Invoice 42.pdf"));
        assert!(!rule_matches("invoice", "receipt.pdf"));
    }

    fn group(id: &str, rules: &[&str]) -> Nook {
        let mut n: Nook = serde_json::from_value(serde_json::json!({
            "Id": id, "Title": id,
            "Placement": {"DisplayId": "d", "DisplayBounds": {"X":0,"Y":0,"Width":1,"Height":1},
                          "Rect": {"X":0,"Y":0,"Width":1,"Height":1}}
        }))
        .unwrap();
        n.sort_rules = rules.iter().map(|r| r.to_string()).collect();
        n
    }

    #[test]
    fn rules_come_before_kinds_and_skip_folder_views() {
        let mut docs = group("docs", &[]);
        docs.collects = Some(crate::model::Category::Documents);
        let mut folder = group("folder", &["*"]);
        folder.kind = NookKind::Folder;
        folder.sort_rules = vec!["invoice".into()];
        let bills = group("bills", &["invoice"]);
        let layout = Layout {
            version: 1,
            nooks: vec![docs, folder, bills],
        };
        let at = |p: &str| nook_for(&layout, p, false).map(|n| n.id.as_str());
        assert_eq!(at(r"C:\Users\m\Desktop\Invoice 7.pdf"), Some("bills"));
        assert_eq!(at(r"C:\Users\m\Desktop\notes.pdf"), Some("docs"));
        assert_eq!(at(r"C:\Users\m\Desktop\song.mp3"), None);
    }
}
