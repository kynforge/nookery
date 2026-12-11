//! What a drop on a nook does (0.1.4's `NookManager.DropEffect` and `Drop`): a group nook
//! claims desktop items and brings anything else onto the user Desktop first; a folder nook
//! moves or copies into its folder. The win crate does the moving; this decides it.

use crate::model::{Nook, NookKind, SortOrder};
use crate::paths::{fold, same};

/// The cursor a drag over a nook shows, and what the drop does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropEffect {
    None,
    Move,
    Copy,
}

/// What a drop needs to know about the desktop folders.
pub struct DropContext<'a> {
    /// The user's own Desktop folder: where items from elsewhere land for a group nook.
    pub user_desktop: &'a str,
    /// True for an item on the desktop (the user's or the shared one).
    pub on_desktop: &'a dyn Fn(&str) -> bool,
    /// True for an item on the shared (Public) desktop.
    pub shared: &'a dyn Fn(&str) -> bool,
    /// `Some` in a sandbox: any path outside it, or a drop target outside it, refuses the
    /// drop.
    pub sandbox_root: Option<&'a str>,
}

impl DropContext<'_> {
    /// True when a drop of `paths` onto `target` (the folder they would land in) must be
    /// refused: nothing was dropped or, in a sandbox, a path or the target isn't plainly
    /// inside the root. In a sandbox, a path with a `.` or `..` segment or a `\\?\` or `\\.\`
    /// prefix is refused outright rather than resolved, so `C:\Sandbox\..\Users` can't slip
    /// through. Junctions and symbolic links inside the root aren't caught here: this is a
    /// lexical check, and the win crate resolves the real paths before anything moves.
    fn refuses(&self, paths: &[String], target: Option<&str>) -> bool {
        if paths.is_empty() {
            return true;
        }
        let Some(root) = self.sandbox_root else {
            return false;
        };
        let contained = |p: &str| plain(p) && is_same_or_inside(p, root);
        !plain(root) || !paths.iter().all(|p| contained(p)) || target.is_some_and(|t| !contained(t))
    }
}

/// Where a drop on `nook` lands: the user Desktop for a group nook, the folder for a folder
/// nook.
fn target<'a>(nook: &'a Nook, cx: &DropContext<'a>) -> Option<&'a str> {
    match nook.kind {
        NookKind::Group => Some(cx.user_desktop),
        NookKind::Folder => nook.folder_path.as_deref(),
    }
}

/// What dropping `paths` on `nook` would do. `internal` is a drag that started in a nook
/// (Nookery's own format); `ctrl` asks for a copy.
pub fn drop_effect(
    nook: &Nook,
    paths: &[String],
    internal: bool,
    ctrl: bool,
    cx: &DropContext,
) -> DropEffect {
    if cx.refuses(paths, target(nook, cx)) {
        return DropEffect::None;
    }
    let copy_or_move = |copy: bool| {
        if copy {
            DropEffect::Copy
        } else {
            DropEffect::Move
        }
    };
    match nook.kind {
        NookKind::Group => {
            if paths.iter().all(|p| (cx.on_desktop)(p)) {
                return DropEffect::Move; // just claiming: nothing moves on disk
            }
            copy_or_move(ctrl || !same_drive(&paths[0], cx.user_desktop))
        }
        NookKind::Folder => {
            let Some(folder) = nook.folder_path.as_deref() else {
                return DropEffect::None;
            };
            if paths
                .iter()
                .any(|p| is_same_or_inside(folder, p) || parent_is(p, folder))
            {
                return DropEffect::None;
            }
            if internal && paths.iter().any(|p| (cx.shared)(p)) {
                return DropEffect::None;
            }
            copy_or_move(ctrl || !same_drive(&paths[0], folder))
        }
    }
}

/// What a drop does, step by step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropPlan {
    /// Claim `claim` now; move or copy `transfer` onto the user Desktop, then claim what
    /// arrived. `index` is where they go in a manually ordered nook.
    Group {
        claim: Vec<String>,
        transfer: Vec<String>,
        copy: bool,
        index: Option<usize>,
    },
    /// Show `sources` first (or they arrive still hidden), then move or copy them into the
    /// folder.
    Folder {
        sources: Vec<String>,
        folder: String,
        copy: bool,
    },
    Nothing,
}

/// The plan for dropping `paths` on `nook` at `index` (0.1.4's `Drop`). A sandbox refuses
/// any path or target outside its root here too.
pub fn plan_drop(
    nook: &Nook,
    paths: &[String],
    index: Option<usize>,
    ctrl: bool,
    cx: &DropContext,
) -> DropPlan {
    if cx.refuses(paths, target(nook, cx)) {
        return DropPlan::Nothing;
    }
    match nook.kind {
        NookKind::Group => {
            let (claim, transfer): (Vec<String>, Vec<String>) =
                paths.iter().cloned().partition(|p| (cx.on_desktop)(p));
            let copy = ctrl
                || transfer
                    .first()
                    .is_some_and(|p| !same_drive(p, cx.user_desktop));
            DropPlan::Group {
                claim,
                transfer,
                copy,
                index: if nook.sort == SortOrder::Manual {
                    index
                } else {
                    None
                },
            }
        }
        NookKind::Folder => {
            let Some(folder) = nook.folder_path.as_deref() else {
                return DropPlan::Nothing;
            };
            let sources: Vec<String> = paths
                .iter()
                .filter(|p| !parent_is(p, folder) && !is_same_or_inside(folder, p))
                .cloned()
                .collect();
            let Some(first) = sources.first() else {
                return DropPlan::Nothing;
            };
            let copy = ctrl || !same_drive(first, folder);
            DropPlan::Folder {
                sources,
                folder: folder.to_owned(),
                copy,
            }
        }
    }
}

fn is_sep(c: char) -> bool {
    c == '\\' || c == '/'
}

/// Forward slashes become backslashes, as `Path.GetFullPath` does.
fn normalized(path: &str) -> String {
    path.replace('/', "\\")
}

/// `Path.TrimEndingDirectorySeparator`, but for every trailing separator and the root too,
/// so `C:\` and `C:` compare the same.
fn trim_end_sep(path: &str) -> &str {
    path.trim_end_matches(is_sep)
}

/// `Path.GetPathRoot`: `C:` for a drive, `\\server\share` for a UNC path (with or without
/// the `\\?\` prefix), empty for a relative path.
fn path_root(path: &str) -> String {
    let p = normalized(path);
    let unc = |rest: &str| -> String {
        let mut parts = rest.split('\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        format!(r"\\{server}\{share}")
    };
    if let Some(rest) = p
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| p.strip_prefix(r"\\.\UNC\"))
    {
        return unc(rest);
    }
    let p = p
        .strip_prefix(r"\\?\")
        .or_else(|| p.strip_prefix(r"\\.\"))
        .unwrap_or(&p);
    if let Some(rest) = p.strip_prefix(r"\\") {
        return unc(rest);
    }
    let mut chars = p.chars();
    match (chars.next(), chars.next()) {
        (Some(d), Some(':')) => format!("{d}:"),
        _ => String::new(),
    }
}

/// True when both paths are on the same drive or share, so a move is a rename.
pub fn same_drive(a: &str, b: &str) -> bool {
    same(&path_root(a), &path_root(b))
}

/// True when `path`'s containing folder is `folder`.
pub fn parent_is(path: &str, folder: &str) -> bool {
    let path = normalized(path);
    let parent = match trim_end_sep(&path).rfind('\\') {
        Some(i) => &path[..i],
        None => "",
    };
    same(trim_end_sep(parent), trim_end_sep(&normalized(folder)))
}

/// True for a path with no `\\?\` or `\\.\` prefix and no `.` or `..` segment.
fn plain(path: &str) -> bool {
    let p = normalized(path);
    !p.starts_with(r"\\?\")
        && !p.starts_with(r"\\.\")
        && !p.split('\\').any(|seg| seg == "." || seg == "..")
}

/// The lexical part of `Path.GetFullPath`: separators normalized, `.` segments dropped and
/// each `..` taking away the segment before it, never the root (`C:` or `\\server\share`).
/// The file system isn't asked. Like `GetFullPath`, a `\\?\` or `\\.\` path is left as it is.
fn collapsed(path: &str) -> String {
    let p = normalized(path);
    if p.starts_with(r"\\?\") || p.starts_with(r"\\.\") {
        return p;
    }
    let (root, rest) = if let Some(unc) = p.strip_prefix(r"\\") {
        let mut parts = unc.splitn(3, '\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        (format!(r"\\{server}\{share}"), parts.next().unwrap_or(""))
    } else {
        let root = path_root(&p);
        let rest = &p[root.len()..];
        (root, rest)
    };
    let mut segments: Vec<&str> = Vec::new();
    for seg in rest.split('\\') {
        match seg {
            "" | "." => {}
            ".." => {
                segments.pop();
            }
            s => segments.push(s),
        }
    }
    let mut out = root;
    for seg in segments {
        out.push('\\');
        out.push_str(seg);
    }
    out
}

/// True when `folder` is `maybe_ancestor` or somewhere inside it, once `.` and `..` are
/// collapsed. `C:\ab` is not inside `C:\a`.
pub fn is_same_or_inside(folder: &str, maybe_ancestor: &str) -> bool {
    let f = fold(trim_end_sep(&collapsed(folder))) + "\\";
    let a = fold(trim_end_sep(&collapsed(maybe_ancestor))) + "\\";
    f.starts_with(&a)
}
