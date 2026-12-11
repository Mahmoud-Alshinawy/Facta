//! How this copy was installed. Shared with the widgets crate (#[path]).

/// A Flatpak gets its updates from Flatpak (Discover, `flatpak update`), so
/// the in-app updater stays off there. Both programs live in /app/bin.
pub fn running_in_flatpak() -> bool {
    #[cfg(target_os = "linux")]
    {
        is_flatpak(
            std::env::var_os("FLATPAK_ID").as_deref(),
            std::path::Path::new("/.flatpak-info").exists(),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn is_flatpak(flatpak_id: Option<&std::ffi::OsStr>, info_file: bool) -> bool {
    flatpak_id.is_some_and(|id| !id.is_empty()) || info_file
}

#[cfg(test)]
mod tests {
    use super::is_flatpak;
    use std::ffi::OsStr;

    #[test]
    fn flatpak_is_recognised_by_its_id_or_info_file() {
        assert!(is_flatpak(Some(OsStr::new("page.facta.Facta")), false));
        assert!(is_flatpak(None, true));
        assert!(!is_flatpak(None, false));
        assert!(!is_flatpak(Some(OsStr::new("")), false));
    }
}
