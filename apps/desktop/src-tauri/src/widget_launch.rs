//! Where Facta looks for the widgets on Linux and macOS. Windows keeps its
//! list in lib.rs (proven on the owner's install).

use std::path::{Path, PathBuf};

fn unique(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = Vec::new();
    for path in paths {
        if !seen.contains(&path) {
            seen.push(path);
        }
    }
    seen
}

/// Linux executables, best first: the Flatpak's /app/bin, the folder Facta
/// itself runs from, then the usual install places.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn linux_candidates(flatpak: bool, exe_dir: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if flatpak {
        paths.push(PathBuf::from("/app/bin/facta-widgets"));
    }
    if let Some(dir) = exe_dir {
        paths.push(dir.join("facta-widgets"));
    }
    if let Some(home) = home {
        paths.push(home.join(".local").join("bin").join("facta-widgets"));
    }
    paths.push(PathBuf::from("/usr/bin/facta-widgets"));
    paths.push(PathBuf::from("/usr/local/bin/facta-widgets"));
    unique(paths)
}

/// macOS app bundles, best first: next to the running Facta.app, then
/// /Applications and ~/Applications. Facta opens the bundle through
/// LaunchServices (`open -a`), so the executable's name inside never matters.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn macos_bundles(exe: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    // …/Facta.app/Contents/MacOS/facta → …/Facta Widgets.app
    let beside = exe.and_then(|exe| {
        let app = exe.ancestors().nth(3)?;
        if app.extension()? != "app" {
            return None;
        }
        app.parent()
    });
    if let Some(dir) = beside {
        paths.push(dir.join("Facta Widgets.app"));
    }
    paths.push(PathBuf::from("/Applications/Facta Widgets.app"));
    if let Some(home) = home {
        paths.push(home.join("Applications").join("Facta Widgets.app"));
    }
    unique(paths)
}

#[cfg(test)]
mod tests {
    use super::{linux_candidates, macos_bundles};
    use std::path::{Path, PathBuf};

    #[test]
    fn flatpak_looks_in_app_bin_first_without_duplicates() {
        let home = Path::new("/home/me");
        let found = linux_candidates(true, Some(Path::new("/app/bin")), Some(home));
        let app_bin = PathBuf::from("/app/bin/facta-widgets");
        assert_eq!(found[0], app_bin);
        assert_eq!(found.iter().filter(|path| **path == app_bin).count(), 1);
        assert_eq!(found.last(), Some(&PathBuf::from("/usr/local/bin/facta-widgets")));
        // On Linux the exe folder /app/bin is the same file and is dropped.
        #[cfg(unix)]
        assert_eq!(found.len(), 4);
    }

    #[test]
    fn outside_flatpak_the_folder_facta_runs_from_comes_first() {
        let exe_dir = Path::new("/opt/facta");
        let home = Path::new("/home/me");
        let found = linux_candidates(false, Some(exe_dir), Some(home));
        assert_eq!(
            found,
            vec![
                exe_dir.join("facta-widgets"),
                home.join(".local").join("bin").join("facta-widgets"),
                PathBuf::from("/usr/bin/facta-widgets"),
                PathBuf::from("/usr/local/bin/facta-widgets"),
            ]
        );
    }

    #[test]
    fn macos_prefers_the_bundle_beside_the_running_facta() {
        let exe = Path::new("/Users/me/Downloads/Facta.app/Contents/MacOS/facta");
        let home = Path::new("/Users/me");
        assert_eq!(
            macos_bundles(Some(exe), Some(home)),
            vec![
                Path::new("/Users/me/Downloads").join("Facta Widgets.app"),
                PathBuf::from("/Applications/Facta Widgets.app"),
                home.join("Applications").join("Facta Widgets.app"),
            ]
        );
    }

    #[test]
    fn macos_ignores_an_executable_outside_a_bundle() {
        let exe = Path::new("/Users/me/src/target/debug/facta");
        assert_eq!(
            macos_bundles(Some(exe), None),
            vec![PathBuf::from("/Applications/Facta Widgets.app")]
        );
    }
}
