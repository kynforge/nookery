//! Versions, what setup does given what's installed, and the update feed.

use nookery_core::release::{
    Feed, FeedError, SetupAction, Version, is_newer, parse_feed, parse_feed_for, setup_action,
};

fn v(s: &str) -> Version {
    s.parse().unwrap()
}

// ---- versions ----------------------------------------------------------------------------------

#[test]
fn versions_order_with_pre_releases_first() {
    assert!(v("1.0.0-rc.1") < v("1.0.0"));
    assert!(v("1.0.0") < v("1.0.1"));
    assert!(v("1.0.1") < v("1.1.0"));
    assert!(v("1.1.0") < v("2.0.0"));
    assert!(v("1.0.0-rc.1") < v("1.0.0-rc.2"));
    assert!(
        v("1.0.0-rc.2") < v("1.0.0-rc.10"),
        "numeric parts compare as numbers"
    );
    assert!(v("1.0.0-beta") < v("1.0.0-rc.1"));
    assert!(v("1.0.0-rc") < v("1.0.0-rc.1"));
    assert!(v("0.9.9") < v("1.0.0-rc.1"));
    assert_eq!(v("1.2.3"), v("1.2.3"));
}

#[test]
fn versions_print_as_they_were_written() {
    for s in ["1.0.0", "1.0.0-rc.1", "10.20.30", "2.0.0-beta.2.x"] {
        assert_eq!(v(s).to_string(), s);
    }
}

#[test]
fn only_plain_versions_parse() {
    for bad in [
        "",
        "1",
        "1.0",
        "1.0.0.0",
        "v1.0.0",
        "1.0.0+build",
        "1.0.0-",
        "1.0.0-rc..1",
        "01.0.0",
        "1.0.0-rc.01",
        "1.a.0",
        " 1.0.0",
        "1.0.0-rc_1",
        "-1.0.0",
    ] {
        assert!(bad.parse::<Version>().is_err(), "{bad:?}");
    }
    assert!(v("1.0.0").is_release());
    assert!(!v("1.0.0-rc.1").is_release());
}

// ---- what setup does ---------------------------------------------------------------------------

#[test]
fn setup_installs_reinstalls_updates_or_finds_a_newer_one() {
    let this = v("1.0.0");
    assert_eq!(setup_action(&this, None), SetupAction::Install);
    assert_eq!(
        setup_action(&this, Some(&v("1.0.0"))),
        SetupAction::Reinstall
    );
    assert_eq!(
        setup_action(&this, Some(&v("1.0.0-rc.1"))),
        SetupAction::Update {
            from: v("1.0.0-rc.1")
        }
    );
    assert_eq!(
        setup_action(&this, Some(&v("1.1.0"))),
        SetupAction::NewerInstalled {
            installed: v("1.1.0")
        }
    );
}

// ---- the feed ----------------------------------------------------------------------------------

const HASH: &str = "00112233445566778899aabbccddeeff00112233445566778899AABBCCDDEEFF";

fn feed_json(fields: &[(&str, serde_json::Value)]) -> Vec<u8> {
    let mut map = serde_json::Map::new();
    map.insert("Version".into(), "1.1.0".into());
    map.insert(
        "Url".into(),
        "https://example.test/Nookery-Setup-1.1.0.exe".into(),
    );
    map.insert("Sha256".into(), HASH.into());
    map.insert("Size".into(), 18_300_000.into());
    map.insert("Notes".into(), serde_json::json!(["Faster nooks."]));
    for (k, value) in fields {
        if value.is_null() {
            map.remove(*k);
        } else {
            map.insert((*k).to_owned(), value.clone());
        }
    }
    serde_json::to_vec(&map).unwrap()
}

fn good() -> Feed {
    parse_feed(&feed_json(&[])).unwrap()
}

#[test]
fn a_good_feed_parses() {
    let feed = good();
    assert_eq!(feed.version, v("1.1.0"));
    assert_eq!(feed.url, "https://example.test/Nookery-Setup-1.1.0.exe");
    assert_eq!(feed.sha256[0], 0x00);
    assert_eq!(feed.sha256[1], 0x11);
    assert_eq!(feed.sha256[31], 0xff);
    assert_eq!(feed.size, 18_300_000);
    assert_eq!(feed.notes, ["Faster nooks."]);
}

#[test]
fn unknown_keys_are_ignored_and_notes_are_optional() {
    let feed = parse_feed(&feed_json(&[
        ("Extra", "x".into()),
        ("Notes", serde_json::Value::Null),
    ]))
    .unwrap();
    assert!(feed.notes.is_empty());
}

#[test]
fn a_feed_needs_https() {
    for url in [
        "http://example.test/x.exe",
        "ftp://example.test/x.exe",
        "https://",
        "file:///C:/x.exe",
        "",
    ] {
        assert_eq!(
            parse_feed(&feed_json(&[("Url", url.into())])).unwrap_err(),
            FeedError::NotHttps,
            "{url}"
        );
    }
    assert!(parse_feed(&feed_json(&[("Url", "HTTPS://example.test/x.exe".into())])).is_ok());
}

#[test]
fn a_feed_needs_a_whole_sha256() {
    assert_eq!(
        parse_feed(&feed_json(&[("Sha256", serde_json::Value::Null)])).unwrap_err(),
        FeedError::BadHash
    );
    assert_eq!(
        parse_feed(&feed_json(&[("Sha256", HASH[..62].into())])).unwrap_err(),
        FeedError::BadHash
    );
    assert_eq!(
        parse_feed(&feed_json(&[("Sha256", format!("{HASH}00").into())])).unwrap_err(),
        FeedError::BadHash
    );
    let not_hex = format!("zz{}", &HASH[2..]);
    assert_eq!(
        parse_feed(&feed_json(&[("Sha256", not_hex.into())])).unwrap_err(),
        FeedError::BadHash
    );
}

#[test]
fn a_feed_over_64_mib_or_empty_is_refused() {
    let max = 64 * 1024 * 1024u64;
    assert!(parse_feed(&feed_json(&[("Size", max.into())])).is_ok());
    assert_eq!(
        parse_feed(&feed_json(&[("Size", (max + 1).into())])).unwrap_err(),
        FeedError::BadSize
    );
    assert_eq!(
        parse_feed(&feed_json(&[("Size", 0.into())])).unwrap_err(),
        FeedError::BadSize
    );
    assert_eq!(
        parse_feed(&feed_json(&[("Size", (-1).into())])).unwrap_err(),
        FeedError::Malformed
    );
}

#[test]
fn a_feed_with_an_unknown_version_format_is_refused() {
    for version in ["1.1", "v1.1.0", "1.1.0+x", "latest"] {
        assert_eq!(
            parse_feed(&feed_json(&[("Version", version.into())])).unwrap_err(),
            FeedError::BadVersion,
            "{version}"
        );
    }
}

#[test]
fn malformed_feeds_are_refused() {
    assert_eq!(parse_feed(b"").unwrap_err(), FeedError::Malformed);
    assert_eq!(parse_feed(b"[1,2]").unwrap_err(), FeedError::Malformed);
    assert_eq!(
        parse_feed(b"{\"Version\":").unwrap_err(),
        FeedError::Malformed
    );
    assert_eq!(
        parse_feed(&feed_json(&[("Version", 1.into())])).unwrap_err(),
        FeedError::Malformed
    );
}

#[test]
fn over_long_notes_are_trimmed_not_refused() {
    let long = "x".repeat(300);
    let feed = parse_feed(&feed_json(&[(
        "Notes",
        serde_json::json!(["one", long, "three", "four", "five"]),
    )]))
    .unwrap();
    assert_eq!(feed.notes.len(), 3);
    assert_eq!(feed.notes[0], "one");
    assert_eq!(feed.notes[1].chars().count(), 120);
    assert_eq!(feed.notes[2], "three");
    // Line breaks inside a note don't make more lines.
    let feed = parse_feed(&feed_json(&[(
        "Notes",
        serde_json::json!(["a\r\nb\tc", "ééé"]),
    )]))
    .unwrap();
    assert_eq!(feed.notes, ["a b c", "ééé"]);
}

#[test]
fn only_a_later_version_is_newer() {
    let feed = good(); // 1.1.0
    assert!(is_newer(&feed, &v("1.0.0")));
    assert!(is_newer(&feed, &v("1.1.0-rc.1")));
    assert!(!is_newer(&feed, &v("1.1.0")));
    assert!(!is_newer(&feed, &v("1.2.0")));
}

#[test]
fn a_feed_for_the_same_or_an_older_version_isnt_newer() {
    let feed = good(); // 1.1.0
    assert!(!is_newer(&feed, &v("1.1.0")));
    assert!(!is_newer(&feed, &v("1.1.1")));
    assert!(!is_newer(&feed, &v("2.0.0-rc.1")));
}

/// A pre-release never offers itself to a release build; a pre-release build takes either.
#[test]
fn a_pre_release_feed_never_updates_a_release_build() {
    let mut feed = good();
    feed.version = v("1.1.0-rc.1");
    assert!(!is_newer(&feed, &v("1.0.0")));
    assert!(is_newer(&feed, &v("1.0.0-rc.1")));
    assert!(is_newer(&feed, &v("1.1.0-beta.2")));
}

#[test]
fn a_release_build_reads_the_github_feed_and_a_development_build_only_its_test_feed() {
    use nookery_core::release::{FEED_URL, GITHUB_FEED_URL, feed_url};
    if option_env!("NOOKERY_FEED_URL").is_none() {
        assert_eq!(FEED_URL, GITHUB_FEED_URL);
    }
    assert!(GITHUB_FEED_URL.starts_with("https://github.com/kynforge/nookery/releases/"));
    // Tests run under the development rules: never the real feed.
    if std::env::var_os("NOOKERY_FEED_URL").is_none() {
        assert_eq!(feed_url(), "");
    }
}

#[test]
fn a_loopback_http_link_is_only_for_a_development_builds_test_feed() {
    let local = |url: &str| feed_json(&[("Url", url.into())]);
    for url in [
        "http://127.0.0.1:8123/Nookery-Setup-1.1.0.exe",
        "http://127.0.0.1/x.exe",
    ] {
        assert!(parse_feed_for(&local(url), true).is_ok(), "{url}");
        assert_eq!(parse_feed(&local(url)), Err(FeedError::NotHttps), "{url}");
        assert_eq!(parse_feed_for(&local(url), false), Err(FeedError::NotHttps));
    }
    for url in [
        "http://127.0.0.1.example.test/x.exe",
        "http://localhost:8123/x.exe",
        "http://127.0.0.2/x.exe",
        "http://127.0.0.1:80@example.test/x.exe",
        "http://example.test/x.exe",
    ] {
        assert_eq!(
            parse_feed_for(&local(url), true),
            Err(FeedError::NotHttps),
            "{url}"
        );
    }
    // https stays fine either way.
    assert!(parse_feed_for(&feed_json(&[]), true).is_ok());
}
