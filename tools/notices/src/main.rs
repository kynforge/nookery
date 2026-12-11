//! `notices`: never shipped. Writes `THIRD-PARTY-NOTICES.txt` at the workspace root: the
//! licence texts of every package `nookery.exe` and `nookery-ui.exe` are built from.
//!
//! - It reads `cargo metadata --format-version 1 --locked --filter-platform
//!   x86_64-pc-windows-msvc` and walks the resolved graph from `nookery` and `nookery-ui`,
//!   following normal dependencies only (no dev or build dependencies). The workspace's own
//!   packages are Nookery itself, so they're left out.
//! - For each package it picks licences from its expression ([`choose`]): from an `OR`, the
//!   alternative earliest on [`ALLOWED`]; an `AND` needs all of its parts. A licence that isn't
//!   on the list (GPL-only, say), or an expression it can't parse, fails the run.
//! - Each licence's text comes from the package's own folder in the local Cargo registry
//!   (`LICENSE*`, `LICENCE*`, `COPYING*` and `LICENSES\`), read offline; `NOTICE*` files are
//!   added. A package that ships no text gets the standard one from `texts\<SPDX>.txt`, with
//!   its authors as the copyright holders where the text has a `{copyright}` line.
//! - The file has one section per distinct text, listing the packages under it.
//!
//! `cargo run -p nookery-notices` writes the file; `-- --check` fails if it would change.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

/// The licences allowed, best first: an `OR` takes the earliest. Slint's royalty-free licence
/// is how Nookery uses Slint (its About page keeps `AboutSlint`, which that licence requires).
/// CDLA-Permissive-2.0 is webpki-roots' (the root certificates' data), through Velopack.
pub const ALLOWED: [&str; 10] = [
    "MIT",
    "Apache-2.0",
    "BSD-3-Clause",
    "BSD-2-Clause",
    "ISC",
    "Zlib",
    "Unicode-3.0",
    "BSL-1.0",
    "LicenseRef-Slint-Royalty-free-2.0",
    "CDLA-Permissive-2.0",
];

/// The executables whose packages are listed.
pub const ROOTS: [&str; 2] = ["nookery", "nookery-ui"];

/// The line that starts each section of the file, and the one under its heading.
pub const SECTION_RULE: &str =
    "==============================================================================";
pub const HEADING_RULE: &str =
    "------------------------------------------------------------------------------";

/// One package, the licences picked for it, and their text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub version: String,
    /// The licences picked, as SPDX ids joined with " AND ".
    pub licence: String,
    pub text: String,
}

// ---- licence expressions -----------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Expr {
    Id(String),
    And(Vec<Expr>),
    Or(Vec<Expr>),
}

fn tokens(expr: &str) -> Vec<String> {
    expr.replace('(', " ( ")
        .replace(')', " ) ")
        // The old form: "MIT/Apache-2.0".
        .replace('/', " OR ")
        .split_whitespace()
        .map(str::to_owned)
        .collect()
}

/// Parses an SPDX expression: `OR` binds looser than `AND`; `WITH <exception>` keeps the
/// licence it follows.
fn parse(expr: &str) -> Result<Expr, String> {
    let tokens = tokens(expr);
    let mut at = 0;
    let parsed = parse_or(&tokens, &mut at)?;
    if at != tokens.len() {
        return Err(format!("can't parse the licence {expr:?}"));
    }
    Ok(parsed)
}

fn parse_or(t: &[String], at: &mut usize) -> Result<Expr, String> {
    let mut parts = vec![parse_and(t, at)?];
    while t.get(*at).is_some_and(|w| w == "OR") {
        *at += 1;
        parts.push(parse_and(t, at)?);
    }
    Ok(if parts.len() == 1 {
        parts.remove(0)
    } else {
        Expr::Or(parts)
    })
}

fn parse_and(t: &[String], at: &mut usize) -> Result<Expr, String> {
    let mut parts = vec![parse_one(t, at)?];
    while t.get(*at).is_some_and(|w| w == "AND") {
        *at += 1;
        parts.push(parse_one(t, at)?);
    }
    Ok(if parts.len() == 1 {
        parts.remove(0)
    } else {
        Expr::And(parts)
    })
}

fn parse_one(t: &[String], at: &mut usize) -> Result<Expr, String> {
    let word = t.get(*at).ok_or("a licence expression ends too soon")?;
    *at += 1;
    let one = if word == "(" {
        let inner = parse_or(t, at)?;
        if t.get(*at).map(String::as_str) != Some(")") {
            return Err("a licence expression's bracket isn't closed".into());
        }
        *at += 1;
        inner
    } else if ["OR", "AND", "WITH", ")"].contains(&word.as_str()) {
        return Err(format!("{word} where a licence should be"));
    } else {
        Expr::Id(word.clone())
    };
    if t.get(*at).is_some_and(|w| w == "WITH") {
        *at += 2; // the exception only adds permissions
    }
    Ok(one)
}

/// The allowed licences an expression needs, and the worst rank among them; `None` if it
/// can't be met from [`ALLOWED`].
fn pick(expr: &Expr) -> Option<(usize, Vec<String>)> {
    match expr {
        Expr::Id(id) => ALLOWED
            .iter()
            .position(|a| a == id)
            .map(|rank| (rank, vec![id.clone()])),
        Expr::And(parts) => {
            let mut worst = 0;
            let mut ids = Vec::new();
            for part in parts {
                let (rank, more) = pick(part)?;
                worst = worst.max(rank);
                for id in more {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
            Some((worst, ids))
        }
        Expr::Or(parts) => parts.iter().filter_map(pick).min_by_key(|(rank, _)| *rank),
    }
}

/// The licences to follow for `expression`, best first by [`ALLOWED`]'s order. An error for
/// an expression that can't be parsed or needs a licence that isn't allowed.
pub fn choose(expression: &str) -> Result<Vec<String>, String> {
    let parsed = parse(expression)?;
    let (_, mut ids) =
        pick(&parsed).ok_or_else(|| format!("the licence {expression:?} isn't allowed"))?;
    ids.sort_by_key(|id| ALLOWED.iter().position(|a| a == id));
    Ok(ids)
}

// ---- licence texts -----------------------------------------------------------------------------

/// Words that name a licence in a file's name, and words its text always has.
fn signs(id: &str) -> (&'static [&'static str], &'static str) {
    match id {
        "MIT" => (&["mit"], "Permission is hereby granted, free of charge"),
        "Apache-2.0" => (&["apache"], "Apache License"),
        "BSD-3-Clause" | "BSD-2-Clause" => {
            (&["bsd"], "Redistribution and use in source and binary")
        }
        "ISC" => (
            &["isc"],
            "Permission to use, copy, modify, and/or distribute",
        ),
        "Zlib" => (&["zlib"], "This software is provided 'as-is'"),
        "Unicode-3.0" => (&["unicode"], "UNICODE LICENSE V3"),
        "BSL-1.0" => (&["bsl", "boost"], "Boost Software License"),
        "LicenseRef-Slint-Royalty-free-2.0" => (&["slint-royalty-free"], "Royalty-free"),
        "CDLA-Permissive-2.0" => (&["cdla"], "Community Data License Agreement"),
        _ => (&[], "\u{0}"),
    }
}

/// The licence-like files in a package's folder and its `LICENSES` folder, by name.
fn licence_files(dir: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for folder in [dir.to_path_buf(), dir.join("LICENSES")] {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        let mut names: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        names.sort();
        for path in names {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let wanted = folder != dir
                || ["license", "licence", "copying", "notice"]
                    .iter()
                    .any(|p| name.starts_with(p));
            if wanted
                && path.is_file()
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                found.push((name, text));
            }
        }
    }
    found
}

/// The package's own text for licence `id`: a file named for it whose text is it, else the
/// one file whose text is it.
fn own_text(files: &[(String, String)], id: &str) -> Option<String> {
    let (names, sign) = signs(id);
    let is_it = |text: &str| text.contains(sign);
    let named = files
        .iter()
        .filter(|(name, _)| !name.starts_with("notice"))
        .filter(|(name, text)| names.iter().any(|n| name.contains(n)) && is_it(text))
        .map(|(_, text)| text.clone());
    let mut named: Vec<String> = named.collect();
    if !named.is_empty() {
        return Some(named.remove(0));
    }
    let mut any: Vec<&String> = files
        .iter()
        .filter(|(name, text)| !name.starts_with("notice") && is_it(text))
        .map(|(_, text)| text)
        .collect();
    (any.len() == 1).then(|| any.remove(0).clone())
}

/// `texts\<id>.txt`, with `{copyright}` filled in.
fn standard_text(texts: &Path, id: &str, copyright: &str) -> Result<String, String> {
    let path = texts.join(format!("{id}.txt"));
    let text = std::fs::read_to_string(&path).map_err(|_| {
        format!("no text for {id}: the package ships none and texts\\{id}.txt is missing")
    })?;
    Ok(text.replace("{copyright}", copyright))
}

/// Line ends made `\n`, trailing spaces gone, and no blank lines at either end.
fn tidy(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(|l| l.trim_end_matches(['\r', ' ', '\t']))
        .collect();
    lines.join("\n").trim_matches('\n').to_owned()
}

/// The `Entry` of one package: its licences, and their texts from its folder or `texts`.
pub fn entry(package: &Value, texts: &Path) -> Result<Entry, String> {
    let name = package["name"].as_str().unwrap_or_default().to_owned();
    let version = package["version"].as_str().unwrap_or_default().to_owned();
    let who = format!("{name} {version}");
    let expression = package["license"]
        .as_str()
        .ok_or_else(|| format!("{who} gives no licence"))?;
    let ids = choose(expression).map_err(|e| format!("{who}: {e}"))?;
    let dir = Path::new(package["manifest_path"].as_str().unwrap_or_default())
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let files = licence_files(&dir);
    let authors: Vec<String> = package["authors"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                // "Name <email>": the name.
                .map(|s| s.split('<').next().unwrap_or(s).trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let copyright = if authors.is_empty() {
        format!("Copyright (c) the {name} authors")
    } else {
        format!("Copyright (c) {}", authors.join(", "))
    };
    let mut parts = Vec::new();
    for id in &ids {
        let text = match own_text(&files, id) {
            Some(text) => text,
            None => standard_text(texts, id, &copyright).map_err(|e| format!("{who}: {e}"))?,
        };
        parts.push(tidy(&text));
    }
    for (file, text) in &files {
        if file.starts_with("notice") {
            parts.push(tidy(text));
        }
    }
    Ok(Entry {
        name,
        version,
        licence: ids.join(" AND "),
        text: parts.join(&format!("\n\n{HEADING_RULE}\n\n")),
    })
}

// ---- the graph ---------------------------------------------------------------------------------

/// Every package `roots` need at run time, by `cargo metadata`'s output: normal dependencies
/// only, the workspace's own packages left out. In name and version order.
pub fn entries(meta: &Value, roots: &[&str], texts: &Path) -> Result<Vec<Entry>, String> {
    let packages: HashMap<&str, &Value> = meta["packages"]
        .as_array()
        .ok_or("cargo metadata gave no packages")?
        .iter()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let nodes: HashMap<&str, &Value> = meta["resolve"]["nodes"]
        .as_array()
        .ok_or("cargo metadata gave no resolved graph")?
        .iter()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let members: BTreeSet<&str> = meta["workspace_members"]
        .as_array()
        .map(|m| m.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut stack: Vec<&str> = packages
        .iter()
        .filter(|(_, p)| roots.contains(&p["name"].as_str().unwrap_or_default()))
        .map(|(id, _)| *id)
        .collect();
    if stack.len() != roots.len() {
        return Err("a root package isn't in the metadata".into());
    }
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let deps = nodes.get(id).and_then(|n| n["deps"].as_array());
        for dep in deps.into_iter().flatten() {
            let normal = dep["dep_kinds"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|k| k["kind"].is_null()));
            if normal && let Some(pkg) = dep["pkg"].as_str() {
                stack.push(pkg);
            }
        }
    }
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for id in seen.into_iter().filter(|id| !members.contains(id)) {
        match entry(packages[id], texts) {
            Ok(e) => out.push(e),
            Err(e) => errors.push(e),
        }
    }
    if !errors.is_empty() {
        errors.sort();
        return Err(errors.join("\n"));
    }
    out.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    Ok(out)
}

/// The file: an introduction, then one section per distinct text, in licence then package
/// order. Each section is [`SECTION_RULE`], `Licence: <ids>`, `Packages: <name version, …>`,
/// [`HEADING_RULE`], then the text.
pub fn render(entries: &[Entry]) -> String {
    let mut sections: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    let mut texts: HashMap<(String, String), String> = HashMap::new();
    let mut by_text: HashMap<(String, String), (String, String)> = HashMap::new();
    for e in entries {
        let key = (e.licence.clone(), e.text.clone());
        let section = by_text
            .entry(key.clone())
            .or_insert_with(|| (e.licence.clone(), e.name.clone()))
            .clone();
        texts.insert(section.clone(), e.text.clone());
        sections
            .entry(section)
            .or_default()
            .push(format!("{} {}", e.name, e.version));
    }
    let mut out = String::from(
        "Third-party notices for Nookery\n\n\
         Nookery is built from the open-source packages listed below. Each section gives a\n\
         licence's text and the packages (with their versions) it covers.\n",
    );
    for (key, packages) in &sections {
        out += &format!(
            "\n{SECTION_RULE}\nLicence: {}\nPackages: {}\n{HEADING_RULE}\n\n{}\n",
            key.0,
            packages.join(", "),
            texts[key]
        );
    }
    out
}

fn metadata(workspace: &Path) -> Result<Value, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = std::process::Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--filter-platform",
            "x86_64-pc-windows-msvc",
            "--manifest-path",
        ])
        .arg(workspace.join("Cargo.toml"))
        .output()
        .map_err(|e| format!("cargo metadata didn't run: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata's output: {e}"))
}

/// The workspace's root, from this tool's own folder.
pub fn workspace() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

/// The file for the workspace as it is now.
pub fn generate() -> Result<String, String> {
    let root = workspace();
    let meta = metadata(&root)?;
    let texts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("texts");
    Ok(render(&entries(&meta, &ROOTS, &texts)?))
}

pub const FILE: &str = "THIRD-PARTY-NOTICES.txt";

fn main() {
    let check = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--check") => true,
        Some(_) => {
            eprintln!("usage: notices [--check]");
            std::process::exit(2);
        }
    };
    let text = match generate() {
        Ok(text) => text,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let path = workspace().join(FILE);
    if check {
        let now = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        if now != text {
            eprintln!("{FILE} is out of date: run `cargo run -p nookery-notices`.");
            std::process::exit(1);
        }
    } else if let Err(e) = std::fs::write(&path, text) {
        eprintln!("{FILE}: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_or_takes_the_earliest_allowed_and_an_and_takes_all() {
        assert_eq!(choose("MIT OR Apache-2.0").unwrap(), ["MIT"]);
        assert_eq!(choose("Apache-2.0 OR MIT").unwrap(), ["MIT"]);
        assert_eq!(choose("MIT/Apache-2.0").unwrap(), ["MIT"]);
        assert_eq!(choose("Unlicense OR MIT").unwrap(), ["MIT"]);
        assert_eq!(
            choose("(MIT OR Apache-2.0) AND Unicode-3.0").unwrap(),
            ["MIT", "Unicode-3.0"]
        );
        assert_eq!(
            choose(
                "GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0"
            )
            .unwrap(),
            ["LicenseRef-Slint-Royalty-free-2.0"]
        );
        assert_eq!(
            choose("Apache-2.0 WITH LLVM-exception OR MIT").unwrap(),
            ["MIT"]
        );
        assert!(choose("GPL-3.0-only").is_err());
        assert!(choose("MIT AND GPL-3.0-only").is_err());
        assert!(choose("MIT OR").is_err());
        assert!(choose("(MIT").is_err());
    }

    /// A fake registry: package folders with (or without) licence files, and the metadata
    /// cargo would give for them.
    fn fixture(dir: &Path) -> Value {
        let package = |name: &str, licence: &str, files: &[(&str, &str)]| {
            let folder = dir.join(format!("{name}-1.0.0"));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("Cargo.toml"), "").unwrap();
            for (file, text) in files {
                std::fs::write(folder.join(file), text).unwrap();
            }
            json!({
                "name": name,
                "version": "1.0.0",
                "id": format!("{name} 1.0.0"),
                "license": licence,
                "authors": ["Ann Author <ann@example.com>"],
                "manifest_path": folder.join("Cargo.toml"),
            })
        };
        let mit = "Copyright (c) Mit Person\n\nPermission is hereby granted, free of charge, to any person";
        let apache = "Apache License\nVersion 2.0";
        let node = |name: &str, deps: &[(&str, Value)]| {
            json!({
                "id": format!("{name} 1.0.0"),
                "deps": deps.iter().map(|(d, kind)| json!({
                    "pkg": format!("{d} 1.0.0"),
                    "dep_kinds": [{ "kind": kind, "target": null }],
                })).collect::<Vec<_>>(),
            })
        };
        json!({
            "packages": [
                package("app", "MIT", &[]),
                package("plain-mit", "MIT", &[("LICENSE", mit)]),
                package("dual", "MIT OR Apache-2.0", &[("LICENSE-APACHE", apache), ("LICENSE-MIT", mit)]),
                package("no-file", "MIT", &[]),
                package("gpl", "GPL-3.0-only", &[("COPYING", "GNU GENERAL PUBLIC LICENSE")]),
                package("dev-only", "GPL-3.0-only", &[]),
            ],
            "workspace_members": ["app 1.0.0"],
            "resolve": { "nodes": [
                node("app", &[
                    ("plain-mit", Value::Null),
                    ("dual", Value::Null),
                    ("no-file", Value::Null),
                    ("dev-only", json!("dev")),
                ]),
                node("gpl-user", &[("gpl", Value::Null)]),
                node("plain-mit", &[]),
                node("dual", &[]),
                node("no-file", &[]),
                node("gpl", &[]),
                node("dev-only", &[]),
            ]},
        })
    }

    fn texts() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("texts")
    }

    #[test]
    fn three_crates_are_written_and_gpl_fails_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let meta = fixture(dir.path());

        let written = entries(&meta, &["app"], &texts()).unwrap();
        let names: Vec<&str> = written.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["dual", "no-file", "plain-mit"]);
        assert!(written.iter().all(|e| e.licence == "MIT"));
        // Its own file, the one named for the licence picked, and the standard text.
        assert!(written[2].text.contains("Mit Person"));
        assert!(written[0].text.contains("Permission is hereby granted"));
        assert!(!written[0].text.contains("Apache License"));
        assert!(written[1].text.contains("Copyright (c) Ann Author"));
        assert!(written[1].text.contains("Permission is hereby granted"));

        // The same app, now needing the GPL-only crate.
        let mut gpl = meta.clone();
        gpl["resolve"]["nodes"][0]["deps"]
            .as_array_mut()
            .unwrap()
            .push(json!({"pkg": "gpl 1.0.0", "dep_kinds": [{"kind": null, "target": null}]}));
        let error = entries(&gpl, &["app"], &texts()).unwrap_err();
        assert!(
            error.contains("gpl 1.0.0") && error.contains("isn't allowed"),
            "{error}"
        );

        // One section per distinct text: the two with the same file share one.
        let file = render(&written);
        assert!(
            file.contains("Licence: MIT\nPackages: dual 1.0.0, plain-mit 1.0.0\n"),
            "{file}"
        );
        assert!(
            file.contains("Licence: MIT\nPackages: no-file 1.0.0\n"),
            "{file}"
        );
        assert_eq!(file.matches(SECTION_RULE).count(), 2);
    }

    #[test]
    fn the_committed_file_is_up_to_date() {
        let now = std::fs::read_to_string(workspace().join(FILE))
            .expect("THIRD-PARTY-NOTICES.txt is committed")
            .replace("\r\n", "\n");
        assert!(
            now == generate().unwrap(),
            "{FILE} is out of date: run `cargo run -p nookery-notices`"
        );
    }
}
