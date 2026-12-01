//! A hard ceiling on this process's working set (`VICTORY_WORKING_SET_MB`;
//! unset or 0, the default: none).
//!
//! On a 16 GB PC where the title commits close to all physical RAM, Windows
//! otherwise trims pages from the desktop and system processes before the
//! game. With a ceiling, pages past the limit are trimmed from this process
//! into Windows' standby and compressed lists first.

/// The ceiling asked for in bytes (`VICTORY_WORKING_SET_MB`, from 1,024 MB up;
/// `None` when unset, 0, or invalid).
pub fn asked() -> Option<u64> {
    let spec = std::env::var("VICTORY_WORKING_SET_MB").ok()?;
    let ceiling = parse_mb(&spec);
    if ceiling.is_none() && spec.trim() != "0" {
        eprintln!(
            "VIctory: VICTORY_WORKING_SET_MB={spec}: expected megabytes, 1024 or more (0: none)"
        );
    }
    ceiling
}

/// Parses a megabyte ceiling (`>= 1024`) into bytes, returning `None` on
/// smaller values, parse errors, or overflow.
pub fn parse_mb(spec: &str) -> Option<u64> {
    let mb: u64 = spec.trim().parse().ok()?;
    if mb < 1024 {
        return None;
    }
    let bytes = mb.checked_mul(1 << 20)?;
    usize::try_from(bytes).ok()?;
    Some(bytes)
}

/// Applies the requested working-set ceiling once before title execution starts.
#[cfg(windows)]
pub fn apply_asked() {
    use windows_sys::Win32::System::Memory::{
        QUOTA_LIMITS_HARDWS_MAX_ENABLE, QUOTA_LIMITS_HARDWS_MIN_DISABLE, SetProcessWorkingSetSizeEx,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let Some(ceiling) = asked() else {
        return;
    };
    const FLOOR: usize = 64 << 20;
    // SAFETY: pseudo-handle for this process; `ceiling` was checked to fit in `usize`.
    let set = unsafe {
        SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            FLOOR,
            ceiling as usize,
            QUOTA_LIMITS_HARDWS_MAX_ENABLE | QUOTA_LIMITS_HARDWS_MIN_DISABLE,
        )
    } != 0;
    let error = if set {
        0
    } else {
        std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
    };
    tracing::info!(
        ceiling_mb = ceiling >> 20,
        set,
        error,
        "working set ceiling (VICTORY_WORKING_SET_MB): past it Windows trims the game's own pages"
    );
    eprintln!(
        "VIctory: working set ceiling {} MB: {}",
        ceiling >> 20,
        if set {
            "set".to_string()
        } else {
            format!("not set (error {error})")
        }
    );
}

#[cfg(test)]
mod tests {
    use super::parse_mb;

    #[test]
    fn the_working_set_ceiling_is_read_in_megabytes_from_1024() {
        assert_eq!(parse_mb("4500"), Some(4500 << 20));
        assert_eq!(parse_mb(" 15000 "), Some(15000 << 20));
        assert_eq!(parse_mb("1023"), None);
        assert_eq!(parse_mb("0"), None);
        assert_eq!(parse_mb("4.5"), None);
        assert_eq!(parse_mb(""), None);
        assert_eq!(parse_mb(&u64::MAX.to_string()), None);
        assert_eq!(parse_mb(&((u64::MAX >> 20) + 1).to_string()), None);
        assert_eq!(
            parse_mb(&(u64::MAX >> 20).to_string()),
            Some((u64::MAX >> 20) << 20)
        );
        assert_eq!(parse_mb("18446744073709551616"), None);
    }
}
