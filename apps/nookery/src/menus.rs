//! The nook's menu and the tray's, as 0.1.4's `BuildNookMenu` and `TrayIcon` built them, for
//! what this plan covers: rename, delete, folder views, Tidy and Settings arrive with later
//! plans. A menu is built as plain data (tested), then shown with `TrackPopupMenu`.

use nookery_core::model::{Category, IconSize, Layout, Nook, NookKind, NookTint, SortOrder};
use nookery_core::tidy;
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, HMENU, MF_CHECKED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, PostMessageW, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, WM_NULL,
};

/// One line of a menu.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry<C> {
    Item {
        label: String,
        command: C,
        checked: bool,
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
    ToggleRolledUp,
    IconSize(IconSize),
    Sort(SortOrder),
    Tint(NookTint),
    /// "Keep tidy": the category this nook collects, or none.
    KeepTidy(Option<Category>),
    OpenFolder,
    NewNook,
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
        NookTint::None => "Glass",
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

    menu.push(sub(
        "Colour",
        TINTS
            .into_iter()
            .map(|t| item(tint_label(t), C::Tint(t), nook.tint == t))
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
    menu
}

/// What the tray's menu can ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    NewNook,
    ToggleHidden,
    Exit,
}

pub fn tray_menu(nooks_hidden: bool) -> Vec<Entry<TrayCommand>> {
    vec![
        item("New nook", TrayCommand::NewNook, false),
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
        Entry::Separator,
        item("Exit", TrayCommand::Exit, false),
    ]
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
/// own modal loop). None when it was dismissed.
pub fn show<C: Copy>(entries: &[Entry<C>], owner: HWND, at: POINT) -> Option<C> {
    let mut commands = Vec::new();
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return None;
    }
    build(menu, entries, &mut commands);
    let chosen = unsafe {
        // The owner must be in front, or the menu doesn't close when the user clicks away.
        SetForegroundWindow(owner);
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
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
            } => {
                commands.push(*command);
                let flags = MF_STRING | if *checked { MF_CHECKED } else { 0 };
                let text = wide(&escape(label));
                unsafe { AppendMenuW(menu, flags, commands.len(), text.as_ptr()) };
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
                "Roll up",
                "-",
                "Icon size",
                "Sort by",
                "Colour",
                "Keep tidy",
                "-",
                "New nook"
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
            labels(submenu(&menu, "Colour")),
            ["Glass", "Blue", "Green", "Amber", "Rose", "Violet"]
        );
        assert_eq!(
            checked(submenu(&menu, "Colour")),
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
                "Keep open",
                "-",
                "Icon size",
                "Sort by",
                "Colour",
                "Open folder",
                "-",
                "New nook"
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
    fn the_tray_menu_names_hide_or_show() {
        assert_eq!(
            labels(&tray_menu(false)),
            ["New nook", "-", "Hide nooks", "-", "Exit"]
        );
        assert_eq!(labels(&tray_menu(true))[2], "Show nooks");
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

    #[test]
    fn ampersands_are_doubled() {
        assert_eq!(escape("Apps & shortcuts"), "Apps && shortcuts");
    }
}
