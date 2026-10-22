//! Guard-byte checks around every buffer handed to the plugin.

use crate::plugin::Entry;
use wfx::abi::FindData;

const GUARD: usize = 64;
const POISON: u8 = 0xa5;

/// Runs `call` on a poisoned, guarded buffer of `len` bytes and returns its contents.
///
/// # Panics
/// If the callee writes outside the buffer.
pub(crate) fn guarded(len: usize, call: impl FnOnce(*mut u8)) -> Vec<u8> {
    let mut buffer = vec![POISON; GUARD + len + GUARD];
    call(buffer[GUARD..].as_mut_ptr());
    let (before, rest) = buffer.split_at(GUARD);
    let (value, after) = rest.split_at(len);
    assert!(
        before.iter().chain(after).all(|&b| b == POISON),
        "plugin wrote outside a {len}-byte buffer"
    );
    value.to_vec()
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

/// Lets the plugin fill a guarded UTF-16 `FindData`; decodes it on success.
pub(crate) fn read_find_data(call: impl FnOnce(*mut FindData) -> bool) -> Option<Entry> {
    let len = size_of::<FindData>();
    let mut found = false;
    let bytes = guarded(len, |ptr| found = call(ptr.cast()));
    if !found {
        return None;
    }
    // SAFETY: `bytes` holds `len` bytes and `FindData` is packed plain data.
    let data = unsafe { bytes.as_ptr().cast::<FindData>().read_unaligned() };
    let name = data.file_name;
    Some(Entry {
        name: String::from_utf16_lossy(until_nul(&name)),
        attributes: data.attributes,
        size: (u64::from(data.size_high) << 32) | u64::from(data.size_low),
        last_write: data.times[2],
    })
}
