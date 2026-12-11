//! Names compared the way Explorer compares them.

use nookery_core::paths::fold;
use std::cmp::Ordering;
use windows_sys::Win32::Globalization::{
    CompareStringEx, LINGUISTIC_IGNORECASE, SORT_DIGITSASNUMBERS,
};

// CompareStringEx results.
const CSTR_LESS_THAN: i32 = 1;
const CSTR_EQUAL: i32 = 2;
const CSTR_GREATER_THAN: i32 = 3;

/// Case-insensitive, with numbers in number order ("file2" before "file10"), in the user's
/// locale, like Explorer: `CompareStringEx` with `LINGUISTIC_IGNORECASE | SORT_DIGITSASNUMBERS`.
pub fn natural_names(a: &str, b: &str) -> Ordering {
    let a16: Vec<u16> = a.encode_utf16().collect();
    let b16: Vec<u16> = b.encode_utf16().collect();
    // SAFETY: both pointers and their explicit lengths describe live UTF-16 buffers; a null
    // locale name means LOCALE_NAME_USER_DEFAULT, and the remaining pointers are optional
    // and null.
    let result = unsafe {
        CompareStringEx(
            std::ptr::null(),
            LINGUISTIC_IGNORECASE | SORT_DIGITSASNUMBERS,
            a16.as_ptr(),
            a16.len() as i32,
            b16.as_ptr(),
            b16.len() as i32,
            std::ptr::null(),
            std::ptr::null(),
            0,
        )
    };
    match result {
        CSTR_LESS_THAN => Ordering::Less,
        CSTR_EQUAL => Ordering::Equal,
        CSTR_GREATER_THAN => Ordering::Greater,
        // 0 means the call failed: fall back to an ordinal comparison of the folded names
        // rather than panic in the middle of sorting.
        _ => fold(a).encode_utf16().cmp(fold(b).encode_utf16()),
    }
}
