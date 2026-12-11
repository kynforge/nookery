//! Explorer's desktop windows (0.1.4's `HidingTests`, the `DesktopWindows` facts). Read-only:
//! these only read window classes, and change nothing on the desktop.

use nookery_win::desktop_layer;
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, GetParent};
use windows_sys::core::w;

#[test]
fn the_desktop_icon_list_is_found_when_explorer_is_running() {
    if desktop_layer::progman().is_null() {
        return; // no Explorer shell (a build server, say)
    }

    let list = desktop_layer::icon_list();

    assert!(desktop_layer::is_icon_list(list));
}

#[test]
fn clicks_on_the_desktop_count_even_while_its_icons_are_hidden() {
    if desktop_layer::progman().is_null() {
        return; // no Explorer shell (a build server, say)
    }
    let list = desktop_layer::icon_list();

    // With quick-hide on, the icon list is hidden and a click lands on the window behind it.
    assert!(desktop_layer::is_desktop_surface(list));
    let def_view = unsafe { GetParent(list) }; // SHELLDLL_DefView
    assert!(desktop_layer::is_desktop_surface(def_view));
    assert!(desktop_layer::is_desktop_surface(desktop_layer::progman()));
    let taskbar = unsafe { FindWindowW(w!("Shell_TrayWnd"), std::ptr::null()) };
    assert!(!desktop_layer::is_desktop_surface(taskbar));
    assert!(!desktop_layer::is_desktop_surface(std::ptr::null_mut()));
}
