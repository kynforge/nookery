//! Paths as Win32 file calls want them.

use std::iter;
use std::path::Path;
use windows_sys::Win32::Foundation::ERROR_INVALID_NAME;

/// `path` as a NUL-terminated UTF-16 string for a Win32 file call. A fully qualified path
/// without a prefix gets `\\?\` (`\\?\UNC\` for a UNC path), so paths over 260 characters
/// work. The prefix also turns off Windows' own clean-up of the path, so that is done here
/// first: `/` becomes `\`, and empty, `.` and `..` parts are resolved. Trailing dots and
/// spaces are kept, so an item whose name ends in one is reached as itself. A path that
/// already has a prefix, or isn't fully qualified, is passed on as it is.
pub fn wide(path: &str) -> Vec<u16> {
    let prefixed = with_prefix(path);
    prefixed
        .as_deref()
        .unwrap_or(path)
        .encode_utf16()
        .chain(iter::once(0))
        .collect()
}

/// Renames `from` to `to` in place (0.1.4's `ShellFileOps.Rename`): `MoveFileExW` with no
/// flags, so it never replaces an item and never falls back to copying. Long paths work.
pub fn rename(from: &str, to: &str) -> std::io::Result<()> {
    let to_io = |code: u32| std::io::Error::from_raw_os_error(code as i32);
    let from = checked(from).map_err(to_io)?;
    let to = checked(to).map_err(to_io)?;
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), 0)
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// `path` as the file system finally resolves it, through every junction and link, in its
/// plain `C:\...` or `\\server\share\...` form. `None` for a path that can't be opened.
pub fn final_path(path: &str) -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, GetFinalPathNameByHandleW, OPEN_EXISTING,
    };
    let wide = checked(path).ok()?;
    // SAFETY: `wide` lives for the call; no access asked, only the handle; closed below.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut buffer = vec![0u16; 32_768];
    // SAFETY: the handle is open; the buffer is as long as said. 0: normalized, DOS name.
    let len = unsafe {
        let len = GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), buffer.len() as u32, 0);
        CloseHandle(handle);
        len as usize
    };
    if len == 0 || len >= buffer.len() {
        return None;
    }
    let full = String::from_utf16(&buffer[..len]).ok()?;
    Some(match full.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => full.strip_prefix(r"\\?\").unwrap_or(&full).to_owned(),
    })
}

/// True when every one of `items` is strictly inside `root` and every one of `folders` is
/// `root` or inside it, once each (and `root`) is resolved through junctions and links with
/// [`final_path`]. Anything that can't be resolved counts as outside. A sandbox's last check
/// before a drop moves anything.
pub fn all_inside(items: &[String], folders: &[&str], root: &str) -> bool {
    use nookery_core::drops::is_same_or_inside;
    let Some(root) = final_path(root) else {
        return false;
    };
    items.iter().all(|p| {
        final_path(p).is_some_and(|p| is_same_or_inside(&p, &root) && !is_same_or_inside(&root, &p))
    }) && folders
        .iter()
        .all(|f| final_path(f).is_some_and(|f| is_same_or_inside(&f, &root)))
}

/// `wide(path)`, or `ERROR_INVALID_NAME` for a path holding a NUL, which Windows would read
/// as a shorter path: a different item.
pub(crate) fn checked(path: &str) -> Result<Vec<u16>, u32> {
    if path.contains('\0') {
        Err(ERROR_INVALID_NAME)
    } else {
        Ok(wide(path))
    }
}

/// Drops one trailing separator, except from a root such as `C:\`, like .NET's
/// `Path.TrimEndingDirectorySeparator`.
pub(crate) fn trim_ending_separator(path: &str) -> &str {
    match path.strip_suffix(['\\', '/']) {
        Some(trimmed) if Path::new(path).parent().is_some() => trimmed,
        _ => path,
    }
}

/// The prefixed form of a fully qualified path that has no prefix; `None` for any other path.
fn with_prefix(path: &str) -> Option<String> {
    let b = path.as_bytes();
    let sep = |i: usize| matches!(b.get(i), Some(b'\\' | b'/'));
    if sep(0) && sep(1) {
        if matches!(b.get(2), Some(b'?' | b'.')) && (sep(3) || b.len() == 3) {
            return None; // \\?\ or \\.\ already
        }
        // \\server\share\...: `..` never climbs above the share.
        return Some(format!(r"\\?\UNC\{}", normalized(&path[2..], 2)));
    }
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && sep(2) {
        return Some(format!(r"\\?\{}\{}", &path[..2], normalized(&path[3..], 0)));
    }
    None
}

/// The parts of `rest` joined with `\`, without empty or `.` parts, each `..` removing the
/// part before it but never one of the first `keep`. A trailing separator is kept.
fn normalized(rest: &str, keep: usize) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in rest.split(['\\', '/']) {
        match part {
            "" | "." => {}
            ".." => {
                if parts.len() > keep {
                    parts.pop();
                }
            }
            p => parts.push(p),
        }
    }
    let mut out = parts.join(r"\");
    if !parts.is_empty() && rest.ends_with(['\\', '/']) {
        out.push('\\');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{checked, wide};

    fn text(w: &[u16]) -> String {
        assert_eq!(w.last(), Some(&0), "NUL-terminated");
        String::from_utf16(&w[..w.len() - 1]).unwrap()
    }

    #[test]
    fn a_drive_letter_path_gets_the_long_path_prefix() {
        assert_eq!(
            text(&wide(r"C:\Users\m\Desktop\a.txt")),
            r"\\?\C:\Users\m\Desktop\a.txt"
        );
        assert_eq!(text(&wide(r"d:\")), r"\\?\d:\");
    }

    #[test]
    fn a_unc_path_gets_the_unc_long_path_prefix() {
        assert_eq!(
            text(&wide(r"\\server\share\Desktop\a.txt")),
            r"\\?\UNC\server\share\Desktop\a.txt"
        );
    }

    #[test]
    fn an_already_prefixed_path_is_left_alone() {
        for p in [
            r"\\?\C:\a\b.txt",
            r"\\?\UNC\server\share\a",
            r"\\?\C:\a\..\b",
            r"\\.\pipe\x",
            r"\??\C:\a",
        ] {
            assert_eq!(text(&wide(p)), p);
        }
    }

    #[test]
    fn a_path_that_isnt_fully_qualified_is_left_alone() {
        for p in [
            r"Desktop\a.txt",
            "a.txt",
            r"\Users\a.txt",
            "C:a.txt",
            r"..\a.txt",
            "",
        ] {
            assert_eq!(text(&wide(p)), p);
        }
    }

    #[test]
    fn a_path_is_cleaned_up_before_it_is_prefixed_as_windows_would_have() {
        assert_eq!(text(&wide(r"C:/a/./b//..\c.txt")), r"\\?\C:\a\c.txt");
        assert_eq!(text(&wide(r"C:\a\..\..\b")), r"\\?\C:\b");
        assert_eq!(text(&wide(r"C:\a\")), r"\\?\C:\a\");
        assert_eq!(text(&wide(r"C:\a\..\")), r"\\?\C:\");
        assert_eq!(
            text(&wide(r"\\server\share\..\x")),
            r"\\?\UNC\server\share\x"
        );
        assert_eq!(text(&wide("//server/share/a")), r"\\?\UNC\server\share\a");
    }

    #[test]
    fn names_outside_ascii_survive() {
        assert_eq!(
            text(&wide("C:\\Désktop\\😀 notes.txt")),
            "\\\\?\\C:\\Désktop\\😀 notes.txt"
        );
    }

    #[test]
    fn a_path_holding_a_nul_is_refused() {
        assert_eq!(checked("C:\\Desktop\0\\a.txt"), Err(123));
        assert_eq!(
            checked(r"C:\a").map(|w| text(&w)),
            Ok(r"\\?\C:\a".to_owned())
        );
    }
}
