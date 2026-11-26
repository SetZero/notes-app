//! A stand-in for one C++ library function that Skia needs and Android lacks.
//!
//! Slint draws with Skia on Android, and the Skia binaries it downloads
//! (rust-skia's `skia-binaries`) were compiled against a newer libc++ than any
//! Android NDK ships (checked: r27, r28 and r29). They call
//! `std::__ndk1::__hash_memory(const void*, size_t)`, the out-of-line byte
//! hash behind `std::hash<std::string>` in libc++ 21. No NDK's libc++ has it,
//! so the app failed to load with "cannot locate symbol".
//!
//! Every caller in this process reaches this one definition, and the hashes
//! never leave the process (they only place entries in hash tables), so any
//! well-mixed deterministic hash is correct here. This one is FNV-1a with a
//! final avalanche step.
//!
//! Remove this file once an NDK's libc++ exports the function, or once
//! skia-binaries are built against the NDK's own libc++; the app then fails
//! to link with a duplicate symbol, which says so.

/// `std::__ndk1::__hash_memory(void const*, unsigned long)`.
///
/// # Safety
/// Called only by C++ code with `len` readable bytes at `data` (`data` may
/// be anything when `len` is 0).
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ZNSt6__ndk113__hash_memoryEPKvm(data: *const u8, len: usize) -> usize {
    let bytes: &[u8] = if len == 0 || data.is_null() {
        &[]
    } else {
        // SAFETY: the caller passes `len` readable bytes, as for any
        // std::hash call; they are not changed while being hashed.
        unsafe { std::slice::from_raw_parts(data, len) }
    };
    hash(bytes) as usize
}

fn hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    // FNV-1a mixes the high bits poorly; spread them (the splitmix64 finaliser).
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

#[cfg(test)]
mod tests {
    use super::hash;

    #[test]
    fn hash_is_deterministic_and_spreads() {
        assert_eq!(hash(b"skia"), hash(b"skia"));
        assert_ne!(hash(b"skia"), hash(b"skib"));
        assert_ne!(hash(b""), hash(b"\0"));
        // Inputs differing in one bit land far apart in the low bits too.
        let low = |h: u64| h & 0xff;
        let distinct: std::collections::HashSet<u64> =
            (0u8..=255).map(|b| low(hash(&[b]))).collect();
        assert!(distinct.len() > 150);
    }
}
