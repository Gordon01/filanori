//! Guard-unit checks around every buffer handed to the plugin.

const GUARD: usize = 64;

/// Runs `call` on a poisoned, guarded buffer of `len` units starting with `init`.
///
/// # Panics
/// If the callee writes outside the buffer or `init` exceeds `len`.
pub(crate) fn guarded<T: Copy + Eq>(
    len: usize,
    poison: T,
    init: &[T],
    call: impl FnOnce(*mut T),
) -> Vec<T> {
    let mut buffer = vec![poison; GUARD + len + GUARD];
    buffer[GUARD..GUARD + init.len()].copy_from_slice(init);
    call(buffer[GUARD..].as_mut_ptr());
    let (before, rest) = buffer.split_at(GUARD);
    let (value, after) = rest.split_at(len);
    let before_overrun = before.iter().rev().position(|&unit| unit != poison);
    let after_overrun = after.iter().position(|&unit| unit != poison);
    let before_changed = before.iter().filter(|&&unit| unit != poison).count();
    let after_changed = after.iter().filter(|&&unit| unit != poison).count();
    assert!(
        before_changed == 0 && after_changed == 0,
        "plugin wrote outside a {len}-unit buffer (before guard: offset {before_overrun:?}, \
         {before_changed} changed; after guard: offset {after_overrun:?}, {after_changed} changed)"
    );
    value.to_vec()
}

/// A guarded UTF-16 buffer of `len` units holding NUL-terminated `init`.
pub(crate) fn guarded_wide(len: usize, init: &str, call: impl FnOnce(*mut u16)) -> Vec<u16> {
    let init: Vec<u16> = init.encode_utf16().chain([0]).collect();
    guarded(len, 0xa5a5, &init, call)
}

/// Returns units before the first NUL.
///
/// # Panics
/// If there is no NUL terminator.
pub(crate) fn until_nul<C: Copy + Default + Eq>(units: &[C]) -> &[C] {
    let len = units
        .iter()
        .position(|&c| c == C::default())
        .expect("string is not NUL-terminated");
    &units[..len]
}

/// Decodes a NUL-terminated UTF-16 buffer.
pub(crate) fn decode(units: &[u16]) -> String {
    String::from_utf16_lossy(until_nul(units))
}

/// NUL-terminated UTF-16 for a host string.
///
/// # Panics
/// If `value` contains NUL.
pub(crate) fn wide(value: &str) -> widestring::U16CString {
    widestring::U16CString::from_str(value).expect("NUL in string")
}

/// Free Pascal `StrPLCopyW(dst, value, max_len)`: copies up to `max_len` units, then NUL.
///
/// # Safety
/// `dst` must be writable for `max_len + 1` units.
pub(crate) unsafe fn str_pl_copy(dst: *mut u16, value: &str, max_len: i32) {
    let max = usize::try_from(max_len).unwrap_or(0);
    let units: Vec<u16> = value.encode_utf16().take(max).collect();
    // SAFETY: forwarded to the caller.
    unsafe {
        dst.copy_from_nonoverlapping(units.as_ptr(), units.len());
        dst.add(units.len()).write(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "before guard: offset Some(0), 1 changed")]
    fn guarded_reports_before_overrun() {
        let _ = guarded(2, 0xa5_u8, &[], |ptr| {
            // SAFETY: `ptr` points 64 units into the guarded allocation.
            unsafe { ptr.sub(1).write(0) };
        });
    }

    #[test]
    #[should_panic(expected = "after guard: offset Some(0), 1 changed")]
    fn guarded_reports_after_overrun() {
        let _ = guarded(2, 0xa5_u8, &[], |ptr| {
            // SAFETY: the guard immediately follows the two-unit buffer.
            unsafe { ptr.add(2).write(0) };
        });
    }
}
