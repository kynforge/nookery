//! The nook's menu, a group nook's item menu and the tray's, as 0.1.4's `BuildNookMenu`,
//! `BuildItemMenu` and `TrayIcon` built them, with the UI plan's additions: the gradients in
//! Colour, a Look submenu, "Nook settings…" and the tray's Settings. A menu is built as plain
//! data (tested), then shown with `TrackPopupMenu`. A folder view's items get Explorer's own
//! menu from the shell helper instead.

use nookery_core::appearance::{gradient_name, look_name};
use nookery_core::model::{
    Category, Gradient, IconSize, Layout, Look, Nook, NookKind, NookTint, SortOrder,
};
use nookery_core::tidy;
use nookery_core::view::Notice;
use nookery_win::desktop_folders::UserFolder;
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, HMENU, MF_CHECKED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, PostMessageW, SetForegroundWindow, SetMenuDefaultItem, TPM_NOANIMATION,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_NULL,
};

/// One line of a menu.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry<C> {
    Item {
        label: String,
        command: C,
        checked: bool,
        /// Drawn bold: what a double-click does.
        bold: bool,
    },
    Separator,
    Sub {
        label: String,
        entries: Vec<Entry<C>>,
    },
}

fn item<C>(label: &str, command: C, checked: bool) -> Entry<C> {
    Entry::Item {
        label: label.to_owned(),
        command,
        checked,
        bold: false,
    }
}

fn sub<C>(label: &str, entries: Vec<Entry<C>>) -> Entry<C> {
    Entry::Sub {
        label: label.to_owned(),
        entries,
    }
}

/// What the nook's menu can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NookCommand {
    /// Renames the nook in place: the title's editor.
    Rename,
    ToggleRolledUp,
    IconSize(IconSize),
    Sort(SortOrder),
    /// A solid tint (or none): clears any gradient.
    Tint(NookTint),
    /// A gradient colour theme, drawn instead of the tint.
    Gradient(Gradient),
    Look(Look),
    /// "Keep tidy": the category this nook collects, or none.
    KeepTidy(Option<Category>),
    OpenFolder,
    NewNook,
    /// "New folder view…": Windows' folder picker, then a nook showing that folder.
    NewFolderView,
    /// "Tidy my desktop…": its preview first.
    Tidy,
    /// "Nook settings…": the nook's own page in Settings (the UI process).
    NookSettings,
    /// "Delete nook…": asks first, with a notice inside the nook.
    DeleteNook,
}

/// 0.1.4's `Category` values, in its order.
pub const CATEGORIES: [Category; 7] = [
    Category::Apps,
    Category::Folders,
    Category::Documents,
    Category::Pictures,
    Category::Media,
    Category::Installers,
    Category::Other,
];

const TINTS: [NookTint; 6] = [
    NookTint::None,
    NookTint::Blue,
    NookTint::Green,
    NookTint::Amber,
    NookTint::Rose,
    NookTint::Violet,
];

fn tint_label(t: NookTint) -> &'static str {
    match t {
        // "Glass" is a look now.
        NookTint::None => "None",
        NookTint::Blue => "Blue",
        NookTint::Green => "Green",
        NookTint::Amber => "Amber",
        NookTint::Rose => "Rose",
        NookTint::Violet => "Violet",
    }
}

/// The menu for a right-click on a nook's title, banner or empty space.
pub fn nook_menu(nook: &Nook) -> Vec<Entry<NookCommand>> {
    use NookCommand as C;
    let group = nook.kind == NookKind::Group;
    let mut menu = vec![
        item("Rename", C::Rename, false),
        item(
            if nook.rolled_up {
                "Keep open"
            } else {
                "Roll up"
            },
            C::ToggleRolledUp,
            false,
        ),
        Entry::Separator,
        sub(
            "Icon size",
            [
                ("Small", IconSize::Small),
                ("Medium", IconSize::Medium),
                ("Large", IconSize::Large),
            ]
            .into_iter()
            .map(|(l, s)| item(l, C::IconSize(s), nook.icon_size == s))
            .collect(),
        ),
    ];

    let mut sorts = Vec::new();
    if group {
        sorts.push(item(
            "My own order",
            C::Sort(SortOrder::Manual),
            nook.sort == SortOrder::Manual,
        ));
    }
    sorts.push(item(
        "Name",
        C::Sort(SortOrder::Name),
        nook.sort == SortOrder::Name || (!group && nook.sort == SortOrder::Manual),
    ));
    sorts.push(item(
        "Type",
        C::Sort(SortOrder::Type),
        nook.sort == SortOrder::Type,
    ));
    sorts.push(item(
        "Date modified",
        C::Sort(SortOrder::DateModified),
        nook.sort == SortOrder::DateModified,
    ));
    menu.push(sub("Sort by", sorts));

    let solid = nook.gradient.is_none();
    let mut colours: Vec<Entry<NookCommand>> = TINTS
        .into_iter()
        .map(|t| item(tint_label(t), C::Tint(t), solid && nook.tint == t))
        .collect();
    colours.push(Entry::Separator);
    colours.extend(
        Gradient::ALL
            .into_iter()
            .map(|g| item(gradient_name(g), C::Gradient(g), nook.gradient == Some(g))),
    );
    menu.push(sub("Color", colours));
    menu.push(sub(
        "Look",
        Look::ALL
            .into_iter()
            .map(|l| item(look_name(l), C::Look(l), nook.look == l))
            .collect(),
    ));

    if group {
        let mut tidy = vec![item("Off", C::KeepTidy(None), nook.collects.is_none())];
        tidy.extend(CATEGORIES.into_iter().map(|c| {
            item(
                &format!("New {}", tidy::title(c).to_lowercase()),
                C::KeepTidy(Some(c)),
                nook.collects == Some(c),
            )
        }));
        menu.push(sub("Keep tidy", tidy));
    } else {
        menu.push(item("Open folder", C::OpenFolder, false));
    }

    menu.push(Entry::Separator);
    menu.push(item("New nook", C::NewNook, false));
    menu.push(item("New folder view…", C::NewFolderView, false));
    menu.push(item("Tidy my desktop…", C::Tidy, false));
    menu.push(Entry::Separator);
    menu.push(item("Nook settings…", C::NookSettings, false));
    menu.push(item("Delete nook…", C::DeleteNook, false));
    menu
}

/// The notice "Delete nook…" shows in the nook (0.1.4's `DeleteNook` question): its first
/// button deletes, its second cancels.
pub fn delete_nook_notice(nook: &Nook) -> Notice {
    Notice {
        title: nookery_core::words::delete_title(&nook.title),
        body: nookery_core::words::delete_body(nook.kind, nook.items.len()),
        buttons: vec!["Delete nook".to_owned(), "Cancel".to_owned()],
        // As 0.1.4's `ConfirmDialog`: the delete button is the accented one, but Enter
        // presses Cancel, so a stray Enter never deletes anything.
        default: CANCEL_BUTTON,
        cancel: Some(CANCEL_BUTTON),
        accent: Some(DELETE_NOOK_BUTTON),
    }
}

/// The "Delete nook" and "Cancel" buttons of [`delete_nook_notice`].
pub const DELETE_NOOK_BUTTON: usize = 0;
pub const CANCEL_BUTTON: usize = 1;

/// What a group nook's item menu can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemCommand {
    Open,
    RunAs,
    OpenWith,
    ShowTarget,
    Rename,
    Remove,
    Delete,
    Properties,
}

/// `BuildItemMenu`: the menu for items in a group nook. Explorer's own menu isn't used there:
/// the items are hidden files, and its Cut, Copy and Send to would carry the hidden flag into
/// other folders. Built from the paths alone (`is_dir`: the one item is a folder), so the
/// main process loads no shell code: a shortcut's target is looked for only when "Open file
/// location" is chosen.
pub fn item_menu(paths: &[String], is_dir: bool) -> Vec<Entry<ItemCommand>> {
    use ItemCommand as C;
    let single = match paths {
        [one] => Some(one.as_str()),
        _ => None,
    };
    let ext = single
        .and_then(|p| std::path::Path::new(p).extension())
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let ext = ext.as_str();
    let n = paths.len();

    let mut menu = vec![Entry::Item {
        label: if n == 1 {
            "Open".to_owned()
        } else {
            format!("Open {n} items")
        },
        command: C::Open,
        checked: false,
        bold: true,
    }];
    if single.is_some() && !is_dir && matches!(ext, ".exe" | ".lnk" | ".bat" | ".cmd" | ".msi") {
        menu.push(item("Run as administrator", C::RunAs, false));
    }
    if single.is_some() && !is_dir && !matches!(ext, ".lnk" | ".url" | ".exe") {
        menu.push(item("Open with…", C::OpenWith, false));
    }
    if single.is_some() && ext == ".lnk" {
        menu.push(item("Open file location", C::ShowTarget, false));
    }
    menu.push(Entry::Separator);
    if single.is_some() {
        menu.push(item("Rename", C::Rename, false));
    }
    menu.push(item(
        &if n == 1 {
            "Remove from nook".to_owned()
        } else {
            format!("Remove {n} items from nook")
        },
        C::Remove,
        false,
    ));
    menu.push(item("Delete", C::Delete, false));
    if single.is_some() {
        menu.push(Entry::Separator);
        menu.push(item("Properties", C::Properties, false));
    }
    menu
}

/// What the tray's menu can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    NewNook,
    NewFolderView,
    /// A folder view of one of the user's folders, with no picker.
    FolderViewOf(UserFolder),
    Tidy,
    ToggleHidden,
    /// Rolls every nook up, or opens them all when every one is rolled up already.
    RollAll,
    /// Settings, in the UI process. Also what a left-click on the icon does.
    Settings,
    /// Settings' About page (Slint's licence asks for an About screen reached from here).
    About,
    /// Shows or hides the always-on-top stats nook.
    StatsNook,
    /// Shown only while an update waits: installs it and starts Nookery again.
    RestartToUpdate,
    Exit,
}

/// `TrayIcon`'s menu. Settings is drawn bold: a left-click on the icon opens it.
/// `stats_on`: the stats nook shows (checked). `update_ready`: an update waits, so "Restart
/// to update" shows above Exit. `all_rolled_up`: whether every nook is rolled up, or `None`
/// with no nooks (then there is nothing to roll, and no item for it).
pub fn tray_menu(
    nooks_hidden: bool,
    stats_on: bool,
    update_ready: bool,
    all_rolled_up: Option<bool>,
) -> Vec<Entry<TrayCommand>> {
    let mut menu = vec![
        item("New nook", TrayCommand::NewNook, false),
        sub("New folder view", {
            let mut places: Vec<Entry<TrayCommand>> = UserFolder::ALL
                .into_iter()
                .map(|f| item(f.name(), TrayCommand::FolderViewOf(f), false))
                .collect();
            places.push(Entry::Separator);
            places.push(item("Choose a folder…", TrayCommand::NewFolderView, false));
            places
        }),
        item("Tidy my desktop…", TrayCommand::Tidy, false),
        Entry::Separator,
        item(
            if nooks_hidden {
                "Show nooks"
            } else {
                "Hide nooks"
            },
            TrayCommand::ToggleHidden,
            false,
        ),
    ];
    if let Some(all) = all_rolled_up {
        menu.push(item(
            if all {
                "Open all nooks"
            } else {
                "Roll up all nooks"
            },
            TrayCommand::RollAll,
            false,
        ));
    }
    menu.extend([
        item("Stats nook", TrayCommand::StatsNook, stats_on),
        Entry::Item {
            label: "Settings".to_owned(),
            command: TrayCommand::Settings,
            checked: false,
            bold: true,
        },
        item("About Nookery", TrayCommand::About, false),
        Entry::Separator,
    ]);
    if update_ready {
        menu.push(item(
            "Restart to update",
            TrayCommand::RestartToUpdate,
            false,
        ));
    }
    menu.push(item("Exit", TrayCommand::Exit, false));
    menu
}

/// One nook collects each category: choosing it here takes it from any other nook
/// (0.1.4's `ClaimCategory`).
pub fn claim_category(layout: &Layout, id: &str, category: Category) -> Layout {
    let mut next = layout.clone();
    for n in &mut next.nooks {
        if n.id == id {
            n.collects = Some(category);
        } else if n.collects == Some(category) {
            n.collects = None;
        }
    }
    next
}

/// Shows `entries` at a screen point, owned by `owner`, and waits for a choice (the menu's
/// own modal loop). None when it was dismissed. `owner` must be a plain hidden window (the
/// app's), never a layered nook, and the menu doesn't fade in: either left it blank white
/// until each item was hovered.
pub fn show<C: Copy>(entries: &[Entry<C>], owner: HWND, at: POINT) -> Option<C> {
    let mut commands = Vec::new();
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return None;
    }
    build(menu, entries, &mut commands);
    #[cfg(feature = "measure")]
    let _watch = nookery_win::measure::MenuWatch::new();
    // Submenus still fade in, which can leave them blank: see `menu_repaint`.
    let _repaint = nookery_win::menu_repaint::MenuRepaint::new();
    let chosen = unsafe {
        // The owner must be in front, or the menu doesn't close when the user clicks away.
        SetForegroundWindow(owner);
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_NOANIMATION,
            at.x,
            at.y,
            0,
            owner,
            std::ptr::null(),
        );
        PostMessageW(owner, WM_NULL, 0, 0);
        DestroyMenu(menu); // and its submenus
        id
    };
    usize::try_from(chosen)
        .ok()
        .and_then(|id| id.checked_sub(1))
        .and_then(|i| commands.get(i).copied())
}

/// Appends `entries` to `menu`; each command's id is its index in `commands` plus one (0 is
/// "nothing chosen").
fn build<C: Copy>(menu: HMENU, entries: &[Entry<C>], commands: &mut Vec<C>) {
    for e in entries {
        match e {
            Entry::Item {
                label,
                command,
                checked,
                bold,
            } => {
                commands.push(*command);
                let flags = MF_STRING | if *checked { MF_CHECKED } else { 0 };
                let text = wide(&escape(label));
                unsafe { AppendMenuW(menu, flags, commands.len(), text.as_ptr()) };
                if *bold {
                    unsafe { SetMenuDefaultItem(menu, commands.len() as u32, 0) };
                }
            }
            Entry::Separator => unsafe {
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            },
            Entry::Sub { label, entries } => {
                let child = unsafe { CreatePopupMenu() };
                if child.is_null() {
                    continue;
                }
                build(child, entries, commands);
                let text = wide(&escape(label));
                unsafe { AppendMenuW(menu, MF_STRING | MF_POPUP, child as usize, text.as_ptr()) };
            }
        }
    }
}

/// A menu shows `&` as an underline for the next letter; `&&` is an ampersand.
fn escape(label: &str) -> String {
    label.replace('&', "&&")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nookery_core::model::{Placement, Rect};

    fn nook(id: &str, kind: NookKind) -> Nook {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 200.0,
        };
        Nook {
            id: id.into(),
            title: id.into(),
            kind,
            folder_path: None,
            items: vec![],
            placement: Placement {
                display_id: "D".into(),
                display_bounds: rect,
                rect,
            },
            rolled_up: false,
            tint: NookTint::Green,
            icon_size: IconSize::Large,
            sort: SortOrder::Manual,
            collects: Some(Category::Pictures),
            sort_rules: Vec::new(),
            look: Default::default(),
            gradient: None,
            transparency: 0,
        }
    }

    fn labels<C>(entries: &[Entry<C>]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                Entry::Item { label, .. } | Entry::Sub { label, .. } => label.clone(),
                Entry::Separator => "-".into(),
            })
            .collect()
    }

    fn submenu<'a, C>(entries: &'a [Entry<C>], name: &str) -> &'a [Entry<C>] {
        entries
            .iter()
            .find_map(|e| match e {
                Entry::Sub { label, entries } if label == name => Some(entries.as_slice()),
                _ => None,
            })
            .expect("submenu")
    }

    fn checked<C: Copy>(entries: &[Entry<C>]) -> Vec<C> {
        entries
            .iter()
            .filter_map(|e| match e {
                Entry::Item {
                    command,
                    checked: true,
                    ..
                } => Some(*command),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_group_nooks_menu() {
        let menu = nook_menu(&nook("n", NookKind::Group));
        assert_eq!(
            labels(&menu),
            [
                "Rename",
                "Roll up",
                "-",
                "Icon size",
                "Sort by",
                "Color",
                "Look",
                "Keep tidy",
                "-",
                "New nook",
                "New folder view…",
                "Tidy my desktop…",
                "-",
                "Nook settings…",
                "Delete nook…"
            ]
        );
        assert_eq!(
            checked(submenu(&menu, "Icon size")),
            [NookCommand::IconSize(IconSize::Large)]
        );
        assert_eq!(
            labels(submenu(&menu, "Sort by")),
            ["My own order", "Name", "Type", "Date modified"]
        );
        assert_eq!(
            checked(submenu(&menu, "Sort by")),
            [NookCommand::Sort(SortOrder::Manual)]
        );
        assert_eq!(
            labels(submenu(&menu, "Color")),
            [
                "None",
                "Blue",
                "Green",
                "Amber",
                "Rose",
                "Violet",
                "-",
                "Aurora",
                "Cyber",
                "Ember",
                "Deep space",
                "Matrix",
                "Frostfire",
                "Blaze",
                "Citrus",
                "Twilight",
                "Tide",
                "Graphite",
                "Wallpaper"
            ]
        );
        assert_eq!(
            checked(submenu(&menu, "Color")),
            [NookCommand::Tint(NookTint::Green)]
        );
        let tidy = submenu(&menu, "Keep tidy");
        assert_eq!(labels(tidy)[0], "Off");
        assert_eq!(labels(tidy)[1], "New apps & shortcuts");
        assert_eq!(tidy.len(), 8);
        assert_eq!(
            checked(tidy),
            [NookCommand::KeepTidy(Some(Category::Pictures))]
        );
    }

    #[test]
    fn a_folder_nooks_menu_opens_the_folder_and_sorts_by_name_for_manual() {
        let menu = nook_menu(&Nook {
            rolled_up: true,
            ..nook("n", NookKind::Folder)
        });
        assert_eq!(
            labels(&menu),
            [
                "Rename",
                "Keep open",
                "-",
                "Icon size",
                "Sort by",
                "Color",
                "Look",
                "Open folder",
                "-",
                "New nook",
                "New folder view…",
                "Tidy my desktop…",
                "-",
                "Nook settings…",
                "Delete nook…"
            ]
        );
        assert_eq!(
            labels(submenu(&menu, "Sort by")),
            ["Name", "Type", "Date modified"]
        );
        assert_eq!(
            checked(submenu(&menu, "Sort by")),
            [NookCommand::Sort(SortOrder::Name)]
        );
    }

    #[test]
    fn a_gradient_is_checked_instead_of_any_tint_and_tint_commands_follow_it() {
        let mut n = nook("n", NookKind::Group);
        n.gradient = Some(Gradient::DeepSpace);
        let menu = nook_menu(&n);
        let colour = submenu(&menu, "Color");
        assert_eq!(
            checked(colour),
            [NookCommand::Gradient(Gradient::DeepSpace)]
        );
        let commands: Vec<NookCommand> = colour
            .iter()
            .filter_map(|e| match e {
                Entry::Item { command, .. } => Some(*command),
                _ => None,
            })
            .collect();
        assert_eq!(commands[0], NookCommand::Tint(NookTint::None));
        assert_eq!(commands[5], NookCommand::Tint(NookTint::Violet));
        assert_eq!(commands[6], NookCommand::Gradient(Gradient::Aurora));
        assert_eq!(commands[10], NookCommand::Gradient(Gradient::Matrix));
        n.gradient = None;
        n.tint = NookTint::None;
        assert_eq!(
            checked(submenu(&nook_menu(&n), "Color")),
            [NookCommand::Tint(NookTint::None)]
        );
    }

    #[test]
    fn the_look_submenu_lists_the_four_looks_with_the_current_one_checked() {
        let mut n = nook("n", NookKind::Folder);
        let menu = nook_menu(&n);
        assert_eq!(
            labels(submenu(&menu, "Look")),
            ["Fluent", "Glass", "Neon", "Minimal"]
        );
        assert_eq!(
            checked(submenu(&menu, "Look")),
            [NookCommand::Look(Look::Fluent)]
        );
        n.look = Look::Neon;
        assert_eq!(
            checked(submenu(&nook_menu(&n), "Look")),
            [NookCommand::Look(Look::Neon)]
        );
    }

    #[test]
    fn nook_settings_is_the_last_line_before_delete_after_the_separator() {
        for kind in [NookKind::Group, NookKind::Folder] {
            let menu = nook_menu(&nook("n", kind));
            let l = labels(&menu);
            let at = l.iter().position(|x| x == "Nook settings…").unwrap();
            assert_eq!(l[at - 1], "-");
            assert_eq!(l[at + 1], "Delete nook…");
            assert_eq!(at + 2, l.len());
            assert!(menu.iter().any(|e| matches!(
                e,
                Entry::Item {
                    command: NookCommand::NookSettings,
                    ..
                }
            )));
        }
    }

    #[test]
    fn deleting_a_nook_asks_with_0_1_4s_words() {
        let mut group = nook("Projects", NookKind::Group);
        let empty = delete_nook_notice(&group);
        assert_eq!(empty.title, "Delete \u{201C}Projects\u{201D}?");
        assert_eq!(empty.body, "It's empty.");
        assert_eq!(empty.buttons, ["Delete nook", "Cancel"]);
        assert_eq!(empty.default, CANCEL_BUTTON, "Enter cancels");
        assert_eq!(empty.cancel, Some(CANCEL_BUTTON));
        assert_eq!(empty.accent, Some(DELETE_NOOK_BUTTON));
        group.items = vec!["a".into()];
        assert_eq!(
            delete_nook_notice(&group).body,
            "Its 1 item go back on your desktop."
        );
        group.items.push("b".into());
        assert_eq!(
            delete_nook_notice(&group).body,
            "Its 2 items go back on your desktop."
        );
        let folder = nook("Downloads", NookKind::Folder);
        assert_eq!(
            delete_nook_notice(&folder).body,
            "The folder itself and everything in it stay exactly where they are."
        );
    }

    #[test]
    fn the_tray_menu_names_hide_or_show() {
        assert_eq!(
            labels(&tray_menu(false, false, false, None)),
            [
                "New nook",
                "New folder view",
                "Tidy my desktop…",
                "-",
                "Hide nooks",
                "Stats nook",
                "Settings",
                "About Nookery",
                "-",
                "Exit"
            ]
        );
        assert_eq!(bold(&tray_menu(false, false, false, None)), ["Settings"]);
        assert_eq!(
            labels(&tray_menu(true, false, false, None))[4],
            "Show nooks"
        );
    }

    #[test]
    fn the_tray_offers_folder_views_of_the_users_folders() {
        let menu = tray_menu(false, false, false, None);
        assert_eq!(
            labels(submenu(&menu, "New folder view")),
            [
                "Downloads",
                "Documents",
                "Pictures",
                "-",
                "Choose a folder…"
            ]
        );
    }

    #[test]
    fn the_tray_menu_rolls_up_all_or_opens_all() {
        assert_eq!(
            labels(&tray_menu(false, false, false, Some(false)))[5],
            "Roll up all nooks"
        );
        assert_eq!(
            labels(&tray_menu(false, false, false, Some(true)))[5],
            "Open all nooks"
        );
    }

    #[test]
    fn the_tray_menu_checks_the_stats_nook() {
        assert_eq!(
            checked(&tray_menu(false, true, false, None)),
            [TrayCommand::StatsNook]
        );
        assert!(checked(&tray_menu(false, false, false, None)).is_empty());
    }

    #[test]
    fn restart_to_update_shows_above_exit_only_while_an_update_waits() {
        let menu = labels(&tray_menu(false, false, true, None));
        assert_eq!(menu[menu.len() - 2..], ["Restart to update", "Exit"]);
        assert!(
            !labels(&tray_menu(false, false, false, None))
                .contains(&"Restart to update".to_owned())
        );
    }

    #[test]
    fn claiming_a_category_takes_it_from_any_other_nook() {
        let layout = Layout {
            nooks: vec![nook("a", NookKind::Group), {
                let mut b = nook("b", NookKind::Group);
                b.collects = None;
                b
            }],
            ..Layout::default()
        };
        let next = claim_category(&layout, "b", Category::Pictures);
        assert_eq!(next.nooks[0].collects, None);
        assert_eq!(next.nooks[1].collects, Some(Category::Pictures));
    }

    fn paths(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| format!(r"C:\Desk\{n}")).collect()
    }

    fn bold<C>(entries: &[Entry<C>]) -> Vec<String> {
        entries
            .iter()
            .filter_map(|e| match e {
                Entry::Item {
                    label, bold: true, ..
                } => Some(label.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn open_is_bold_and_counts_the_items() {
        let one = item_menu(&paths(&["a.txt"]), false);
        assert_eq!(labels(&one)[0], "Open");
        assert_eq!(bold(&one), ["Open"]);
        let three = item_menu(&paths(&["a.txt", "b.txt", "c.txt"]), false);
        assert_eq!(labels(&three)[0], "Open 3 items");
        assert_eq!(bold(&three), ["Open 3 items"]);
    }

    #[test]
    fn run_as_administrator_shows_for_one_program_and_never_a_folder() {
        for name in ["a.exe", "a.LNK", "a.bat", "a.cmd", "a.msi"] {
            let menu = item_menu(&paths(&[name]), false);
            assert!(
                labels(&menu).contains(&"Run as administrator".into()),
                "{name}"
            );
        }
        for (name, dir) in [("a.txt", false), ("a.exe", true)] {
            let menu = item_menu(&paths(&[name]), dir);
            assert!(
                !labels(&menu).contains(&"Run as administrator".into()),
                "{name}"
            );
        }
        let two = item_menu(&paths(&["a.exe", "b.exe"]), false);
        assert!(!labels(&two).contains(&"Run as administrator".into()));
    }

    #[test]
    fn open_with_shows_for_one_file_that_isnt_a_shortcut_or_program() {
        let has = |names: &[&str], dir: bool| {
            labels(&item_menu(&paths(names), dir)).contains(&"Open with…".into())
        };
        assert!(has(&["a.txt"], false));
        assert!(has(&["a.bat"], false));
        assert!(!has(&["a.lnk"], false));
        assert!(!has(&["a.url"], false));
        assert!(!has(&["a.EXE"], false));
        assert!(!has(&["Folder"], true));
        assert!(!has(&["a.txt", "b.txt"], false));
    }

    #[test]
    fn open_file_location_shows_for_one_shortcut_without_reading_it() {
        // The path doesn't exist: the menu is built from the name alone.
        let menu = item_menu(&paths(&["Missing.lnk"]), false);
        assert!(labels(&menu).contains(&"Open file location".into()));
        assert!(
            !labels(&item_menu(&paths(&["a.txt"]), false)).contains(&"Open file location".into())
        );
        assert!(
            !labels(&item_menu(&paths(&["a.lnk", "b.lnk"]), false))
                .contains(&"Open file location".into())
        );
    }

    #[test]
    fn rename_and_properties_show_only_for_one_item() {
        let one = item_menu(&paths(&["a.txt"]), false);
        assert!(labels(&one).contains(&"Rename".into()));
        assert!(labels(&one).contains(&"Properties".into()));
        let two = item_menu(&paths(&["a.txt", "b.txt"]), false);
        assert!(!labels(&two).contains(&"Rename".into()));
        assert!(!labels(&two).contains(&"Properties".into()));
    }

    #[test]
    fn remove_counts_and_separators_sit_where_0_1_4_put_them() {
        assert_eq!(
            labels(&item_menu(&paths(&["a.lnk"]), false)),
            [
                "Open",
                "Run as administrator",
                "Open file location",
                "-",
                "Rename",
                "Remove from nook",
                "Delete",
                "-",
                "Properties"
            ]
        );
        assert_eq!(
            labels(&item_menu(&paths(&["a.txt", "b.txt"]), false)),
            ["Open 2 items", "-", "Remove 2 items from nook", "Delete"]
        );
        let menu = item_menu(&paths(&["a.txt"]), false);
        let commands: Vec<ItemCommand> = menu
            .iter()
            .filter_map(|e| match e {
                Entry::Item { command, .. } => Some(*command),
                _ => None,
            })
            .collect();
        assert_eq!(
            commands,
            [
                ItemCommand::Open,
                ItemCommand::OpenWith,
                ItemCommand::Rename,
                ItemCommand::Remove,
                ItemCommand::Delete,
                ItemCommand::Properties
            ]
        );
    }

    #[test]
    fn ampersands_are_doubled() {
        assert_eq!(escape("Apps & shortcuts"), "Apps && shortcuts");
    }
}
