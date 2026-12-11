mod common;

use nookery_core::drops::{
    DropContext, DropEffect, DropPlan, drop_effect, is_same_or_inside, parent_is, plan_drop,
    same_drive,
};
use nookery_core::model::{Nook, NookKind, SortOrder};

const USER: &str = r"C:\Users\me\Desktop";
const PUBLIC: &str = r"C:\Users\Public\Desktop";

fn on_desktop(p: &str) -> bool {
    parent_is(p, USER) || parent_is(p, PUBLIC)
}

fn shared(p: &str) -> bool {
    parent_is(p, PUBLIC)
}

fn cx() -> DropContext<'static> {
    DropContext {
        user_desktop: USER,
        on_desktop: &on_desktop,
        shared: &shared,
        sandbox_root: None,
    }
}

fn s(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|p| p.to_string()).collect()
}

fn group() -> Nook {
    common::group("g", &[])
}

fn folder_nook(folder: Option<&str>) -> Nook {
    Nook {
        kind: NookKind::Folder,
        folder_path: folder.map(str::to_owned),
        ..common::group("f", &[])
    }
}

const PROJECTS: &str = r"C:\Work\Projects";

/// (nook, paths, internal, ctrl, expected, why)
type Case = (Nook, Vec<String>, bool, bool, DropEffect, &'static str);

#[test]
fn drop_effects_follow_each_branch() {
    use DropEffect::*;
    // (nook, paths, internal, ctrl, expected, why)
    let cases: Vec<Case> = vec![
        (group(), s(&[]), false, false, None, "nothing dropped"),
        (
            group(),
            s(&[r"C:\Users\me\Desktop\a.txt"]),
            true,
            false,
            Move,
            "claiming a desktop item",
        ),
        (
            group(),
            s(&[r"C:\Users\Public\Desktop\Steam.lnk"]),
            false,
            true,
            Move,
            "claiming ignores Ctrl",
        ),
        (
            group(),
            s(&[r"C:\Downloads\b.txt"]),
            false,
            false,
            Move,
            "same drive",
        ),
        (
            group(),
            s(&[r"D:\Downloads\b.txt"]),
            false,
            false,
            Copy,
            "another drive",
        ),
        (
            group(),
            s(&[r"C:\Downloads\b.txt"]),
            false,
            true,
            Copy,
            "Ctrl copies",
        ),
        (
            group(),
            s(&[r"C:\Users\me\Desktop\a.txt", r"D:\b.txt"]),
            false,
            false,
            Move,
            "first path's drive",
        ),
        (
            folder_nook(Some(PROJECTS)),
            s(&[r"C:\Downloads\b.txt"]),
            false,
            false,
            Move,
            "folder, same drive",
        ),
        (
            folder_nook(Some(PROJECTS)),
            s(&[r"E:\b.txt"]),
            false,
            false,
            Copy,
            "folder, another drive",
        ),
        (
            folder_nook(Some(PROJECTS)),
            s(&[r"C:\Downloads\b.txt"]),
            false,
            true,
            Copy,
            "folder, Ctrl",
        ),
        (
            folder_nook(Some(PROJECTS)),
            s(&[PROJECTS]),
            false,
            false,
            None,
            "into itself",
        ),
        (
            folder_nook(Some(PROJECTS)),
            s(&[r"C:\Work"]),
            false,
            false,
            None,
            "into a folder inside the dragged one",
        ),
        (
            folder_nook(Some(PROJECTS)),
            s(&[r"C:\Downloads\b.txt", r"c:\work\projects\c.txt"]),
            false,
            false,
            None,
            "already in that folder",
        ),
        (
            folder_nook(Some(PROJECTS)),
            s(&[r"C:\Users\Public\Desktop\Steam.lnk"]),
            true,
            false,
            None,
            "internal shared item",
        ),
        (
            folder_nook(Some(PROJECTS)),
            s(&[r"C:\Users\Public\Desktop\Steam.lnk"]),
            false,
            false,
            Move,
            "shared item from Explorer",
        ),
        (
            folder_nook(Option::None),
            s(&[r"C:\Downloads\b.txt"]),
            false,
            false,
            None,
            "a folder nook with no folder",
        ),
    ];
    for (nook, paths, internal, ctrl, expected, why) in cases {
        assert_eq!(
            drop_effect(&nook, &paths, internal, ctrl, &cx()),
            expected,
            "{why}"
        );
    }
}

#[test]
fn a_sandbox_refuses_any_path_outside_its_root() {
    let root = r"C:\Sandbox";
    let sandbox = DropContext {
        user_desktop: r"C:\Sandbox\Desktop",
        on_desktop: &|p| parent_is(p, r"C:\Sandbox\Desktop"),
        shared: &|_| false,
        sandbox_root: Some(root),
    };
    let inside = s(&[r"C:\Sandbox\Desktop\a.txt", r"C:\Sandbox\Other\b.txt"]);
    let mixed = s(&[r"C:\Sandbox\Desktop\a.txt", r"C:\Users\me\Desktop\b.txt"]);
    let lookalike = s(&[r"C:\SandboxX\b.txt"]);
    let sandbox_folder = folder_nook(Some(r"C:\Sandbox\Folder"));

    assert_eq!(
        drop_effect(&group(), &inside, false, false, &sandbox),
        DropEffect::Move
    );
    assert_eq!(
        drop_effect(&group(), &mixed, false, false, &sandbox),
        DropEffect::None
    );
    assert_eq!(
        drop_effect(&group(), &lookalike, false, false, &sandbox),
        DropEffect::None
    );
    assert_eq!(
        drop_effect(&sandbox_folder, &mixed, false, false, &sandbox),
        DropEffect::None
    );
    assert_eq!(
        plan_drop(&group(), &mixed, None, false, &sandbox),
        DropPlan::Nothing
    );
    assert_eq!(
        plan_drop(&sandbox_folder, &mixed, None, false, &sandbox),
        DropPlan::Nothing
    );
    assert_eq!(
        drop_effect(&sandbox_folder, &inside, false, false, &sandbox),
        DropEffect::Move
    );
}

#[test]
fn a_sandbox_refuses_dot_segments_and_device_prefixes() {
    let sandbox = DropContext {
        user_desktop: r"C:\Sandbox\Desktop",
        on_desktop: &|p| parent_is(p, r"C:\Sandbox\Desktop"),
        shared: &|_| false,
        sandbox_root: Some(r"C:\Sandbox"),
    };
    let sandbox_folder = folder_nook(Some(r"C:\Sandbox\Folder"));
    for path in [
        r"C:\Sandbox\..\Users\me\Desktop\x.txt",
        r"C:\Sandbox\Desktop\..\..\Users\me\x.txt",
        r"C:/Sandbox/../Users/me/x.txt",
        r"C:\Sandbox\.\Desktop\a.txt",
        r"C:\Sandbox\Desktop\..\Other\b.txt", // even one that stays inside
        r"\\?\C:\Sandbox\Desktop\a.txt",
        r"\\.\C:\Sandbox\Desktop\a.txt",
    ] {
        let paths = s(&[path]);
        for nook in [group(), sandbox_folder.clone()] {
            assert_eq!(
                drop_effect(&nook, &paths, false, false, &sandbox),
                DropEffect::None,
                "{path}"
            );
            assert_eq!(
                plan_drop(&nook, &paths, None, false, &sandbox),
                DropPlan::Nothing,
                "{path}"
            );
        }
    }
}

#[test]
fn a_sandbox_refuses_a_target_outside_its_root() {
    let inside = s(&[r"C:\Sandbox\Other\b.txt"]);
    let real_desktop = DropContext {
        user_desktop: r"C:\Users\me\Desktop",
        on_desktop: &|_| false,
        shared: &|_| false,
        sandbox_root: Some(r"C:\Sandbox"),
    };
    assert_eq!(
        drop_effect(&group(), &inside, false, false, &real_desktop),
        DropEffect::None
    );
    assert_eq!(
        plan_drop(&group(), &inside, None, false, &real_desktop),
        DropPlan::Nothing
    );

    let sandbox = DropContext {
        user_desktop: r"C:\Sandbox\Desktop",
        ..real_desktop
    };
    for folder in [r"C:\Work\Projects", r"C:\Sandbox\..\Work"] {
        let nook = folder_nook(Some(folder));
        assert_eq!(
            drop_effect(&nook, &inside, false, false, &sandbox),
            DropEffect::None,
            "{folder}"
        );
        assert_eq!(
            plan_drop(&nook, &inside, None, false, &sandbox),
            DropPlan::Nothing,
            "{folder}"
        );
    }
}

#[test]
fn a_drop_into_itself_is_caught_through_dot_segments() {
    let nook = folder_nook(Some(r"C:\Work\Projects\..\Projects"));
    assert_eq!(
        drop_effect(&nook, &s(&[r"C:\Work"]), false, false, &cx()),
        DropEffect::None
    );
    let nook = folder_nook(Some(r"C:\Work\Projects\Sub"));
    assert_eq!(
        drop_effect(&nook, &s(&[r"C:\Work\.\Projects"]), false, false, &cx()),
        DropEffect::None
    );
}

#[test]
fn a_group_drop_claims_desktop_items_and_transfers_the_rest() {
    let paths = s(&[
        r"C:\Users\me\Desktop\a.txt",
        r"D:\b.txt",
        r"C:\Users\Public\Desktop\c.lnk",
        r"C:\d.txt",
    ]);

    let plan = plan_drop(&group(), &paths, Some(2), false, &cx());

    assert_eq!(
        plan,
        DropPlan::Group {
            claim: s(&[
                r"C:\Users\me\Desktop\a.txt",
                r"C:\Users\Public\Desktop\c.lnk"
            ]),
            transfer: s(&[r"D:\b.txt", r"C:\d.txt"]),
            copy: true, // the first item to transfer is on another drive
            index: Some(2),
        }
    );
}

#[test]
fn a_group_drop_moves_on_the_same_drive_and_copies_with_ctrl() {
    let paths = s(&[r"C:\d.txt"]);
    let plan = |ctrl| plan_drop(&group(), &paths, None, ctrl, &cx());
    assert!(matches!(plan(false), DropPlan::Group { copy: false, .. }));
    assert!(matches!(plan(true), DropPlan::Group { copy: true, .. }));
}

#[test]
fn a_group_drop_keeps_the_index_only_for_manual_order() {
    let paths = s(&[r"C:\Users\me\Desktop\a.txt"]);
    for (sort, expected) in [
        (SortOrder::Manual, Some(1)),
        (SortOrder::Name, None),
        (SortOrder::Type, None),
        (SortOrder::DateModified, None),
    ] {
        let nook = Nook { sort, ..group() };
        match plan_drop(&nook, &paths, Some(1), false, &cx()) {
            DropPlan::Group { index, .. } => assert_eq!(index, expected, "{sort:?}"),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_folder_drop_leaves_out_sources_already_there() {
    let paths = s(&[
        r"C:\Work\Projects\in.txt",
        r"C:\Downloads\b.txt",
        r"C:\Work",
        r"D:\c.txt",
    ]);

    let plan = plan_drop(&folder_nook(Some(PROJECTS)), &paths, Some(0), false, &cx());

    assert_eq!(
        plan,
        DropPlan::Folder {
            sources: s(&[r"C:\Downloads\b.txt", r"D:\c.txt"]),
            folder: PROJECTS.into(),
            copy: false,
        }
    );
}

#[test]
fn a_folder_drop_copies_across_drives_or_with_ctrl() {
    let nook = folder_nook(Some(PROJECTS));
    let across = plan_drop(&nook, &s(&[r"D:\c.txt"]), None, false, &cx());
    let ctrl = plan_drop(&nook, &s(&[r"C:\c.txt"]), None, true, &cx());
    assert!(matches!(across, DropPlan::Folder { copy: true, .. }));
    assert!(matches!(ctrl, DropPlan::Folder { copy: true, .. }));
}

#[test]
fn a_folder_drop_with_nothing_to_do_is_nothing() {
    let nook = folder_nook(Some(PROJECTS));
    assert_eq!(
        plan_drop(&nook, &s(&[r"C:\Work\Projects\in.txt"]), None, false, &cx()),
        DropPlan::Nothing
    );
    assert_eq!(
        plan_drop(&folder_nook(None), &s(&[r"C:\b.txt"]), None, false, &cx()),
        DropPlan::Nothing
    );
    assert_eq!(
        plan_drop(&group(), &[], None, false, &cx()),
        DropPlan::Nothing
    );
}

#[test]
fn same_drive_ignores_case_and_handles_unc_roots() {
    let cases = [
        (r"C:\a\b.txt", r"c:\x", true),
        (r"C:\a", r"D:\a", false),
        (r"c:/a", r"C:\b", true),
        (r"\\server\share\a.txt", r"\\SERVER\Share\b\c", true),
        (r"\\server\share\a.txt", r"\\server\other\a.txt", false),
        (r"\\server\share\a.txt", r"C:\a.txt", false),
        (r"\\?\C:\long\a.txt", r"C:\b", true),
        (r"\\?\UNC\server\share\a", r"\\server\share\b", true),
    ];
    for (a, b, expected) in cases {
        assert_eq!(same_drive(a, b), expected, "{a} vs {b}");
    }
}

#[test]
fn parent_is_compares_the_containing_folder() {
    assert!(parent_is(r"C:\Work\Projects\a.txt", r"c:\work\projects"));
    assert!(parent_is(r"C:\Work\Projects\a.txt", r"C:\Work\Projects\"));
    assert!(!parent_is(
        r"C:\Work\Projects\Sub\a.txt",
        r"C:\Work\Projects"
    ));
    assert!(!parent_is(r"C:\Work\a.txt", r"C:\Work\Projects"));
    assert!(parent_is(r"C:\a.txt", r"C:\"));
}

#[test]
fn is_same_or_inside_does_not_mistake_a_longer_name() {
    assert!(is_same_or_inside(r"C:\a", r"C:\a"));
    assert!(is_same_or_inside(r"C:\a\", r"c:\A"));
    assert!(is_same_or_inside(r"C:\a\b\c", r"C:\a"));
    assert!(!is_same_or_inside(r"C:\a", r"C:\ab"));
    assert!(!is_same_or_inside(r"C:\ab", r"C:\a"));
    assert!(!is_same_or_inside(r"C:\a", r"C:\a\b"));
}

#[test]
fn is_same_or_inside_collapses_dot_segments() {
    assert!(!is_same_or_inside(r"C:\Sandbox\..\Users\me", r"C:\Sandbox"));
    assert!(is_same_or_inside(r"C:\Sandbox\a\..\b", r"C:\Sandbox"));
    assert!(is_same_or_inside(r"C:\a\.\b", r"C:\a\b"));
    assert!(!is_same_or_inside(r"C:\..\..\Users", r"C:\Users\me"));
    assert!(is_same_or_inside(r"C:\..\..\Users\me", r"C:\Users"));
    assert!(!is_same_or_inside(
        r"\server\share\..\other",
        r"\server\share\x"
    ));
    assert!(is_same_or_inside(r"\server\share\a\..\b", r"\server\share"));
}
