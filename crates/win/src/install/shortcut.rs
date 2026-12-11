//! The Start menu shortcut, `Nookery.lnk`: written and read with `IShellLinkW`, with its
//! AppUserModelID set through its property store, so the tray's notifications show "Nookery"
//! and its icon. COM is used on the calling thread, apartment-threaded, as the shell helper
//! does.

use std::io;
use std::path::Path;
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemAlloc, CoUninitialize, IPersistFile, STGM_READ,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
use windows::core::{HSTRING, Interface, PWSTR};

/// What a shortcut holds, as read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub target: String,
    pub arguments: String,
    pub icon: String,
    pub icon_index: i32,
    pub description: String,
    pub app_id: String,
}

/// COM on this thread for as long as it lives, if it wasn't already on in another model.
struct Com(bool);

impl Com {
    fn new() -> io::Result<Com> {
        // SAFETY: no reserved pointer; balanced in Drop only when it succeeded.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_ok() {
            Ok(Com(true))
        } else if hr == RPC_E_CHANGED_MODE {
            // Already on, multithreaded: the shell link works there too.
            Ok(Com(false))
        } else {
            Err(io::Error::from_raw_os_error(hr.0))
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    }
}

fn os(e: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(e.code().0)
}

/// Writes a shortcut at `path` to `target` (no arguments), with `target`'s first icon, the
/// folder holding `target` as its working folder, `description`, and `app_id`.
pub fn write(path: &Path, target: &Path, description: &str, app_id: &str) -> io::Result<()> {
    let _com = Com::new()?;
    // SAFETY: plain COM calls on this thread, which has COM.
    unsafe {
        let link: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(os)?;
        link.SetPath(&HSTRING::from(target)).map_err(os)?;
        link.SetArguments(&HSTRING::new()).map_err(os)?;
        if let Some(folder) = target.parent() {
            link.SetWorkingDirectory(&HSTRING::from(folder))
                .map_err(os)?;
        }
        link.SetIconLocation(&HSTRING::from(target), 0)
            .map_err(os)?;
        link.SetDescription(&HSTRING::from(description))
            .map_err(os)?;

        let store: IPropertyStore = link.cast().map_err(os)?;
        let value = lpwstr(app_id)?;
        store.SetValue(&PKEY_AppUserModel_ID, &value).map_err(os)?;
        store.Commit().map_err(os)?;

        let file: IPersistFile = link.cast().map_err(os)?;
        file.Save(&HSTRING::from(path), true).map_err(os)?;
    }
    Ok(())
}

/// A `VT_LPWSTR` PROPVARIANT holding `s`. Its Drop frees the string (`PropVariantClear`).
fn lpwstr(s: &str) -> io::Result<PROPVARIANT> {
    let units: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a fresh allocation of the size asked for; freed by PropVariantClear.
    let memory = unsafe { CoTaskMemAlloc(units.len() * 2) }.cast::<u16>();
    if memory.is_null() {
        return Err(io::Error::from(io::ErrorKind::OutOfMemory));
    }
    let mut value = PROPVARIANT::default();
    // SAFETY: `memory` holds `units.len()` u16s; the union's string field is set together
    // with its type, so the PROPVARIANT is valid.
    unsafe {
        std::ptr::copy_nonoverlapping(units.as_ptr(), memory, units.len());
        let inner = &mut value.Anonymous.Anonymous;
        inner.vt = VT_LPWSTR;
        inner.Anonymous.pwszVal = PWSTR(memory);
    }
    Ok(value)
}

/// Reads the shortcut at `path`, without resolving it.
pub fn read(path: &Path) -> io::Result<Shortcut> {
    let _com = Com::new()?;
    let text = |buffer: &[u16]| {
        let len = buffer.iter().position(|&u| u == 0).unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..len])
    };
    // SAFETY: plain COM calls on this thread, which has COM.
    unsafe {
        let link: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(os)?;
        let file: IPersistFile = link.cast().map_err(os)?;
        file.Load(&HSTRING::from(path), STGM_READ).map_err(os)?;
        let mut buffer = vec![0u16; 32_768];
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0)
            .map_err(os)?;
        let target = text(&buffer);
        buffer.fill(0);
        link.GetArguments(&mut buffer).map_err(os)?;
        let arguments = text(&buffer);
        buffer.fill(0);
        let mut icon_index = 0;
        link.GetIconLocation(&mut buffer, &mut icon_index)
            .map_err(os)?;
        let icon = text(&buffer);
        buffer.fill(0);
        link.GetDescription(&mut buffer).map_err(os)?;
        let description = text(&buffer);
        let store: IPropertyStore = link.cast().map_err(os)?;
        let value = store.GetValue(&PKEY_AppUserModel_ID).map_err(os)?;
        Ok(Shortcut {
            target,
            arguments,
            icon,
            icon_index,
            description,
            app_id: value.to_string(),
        })
    }
}
