//! Sidebar shortcuts: known folders and drives.

use std::path::PathBuf;

use explore_platform::{Place, Places};
use windows::Win32::Storage::FileSystem::GetLogicalDrives;

pub(crate) fn places() -> Places {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("C:\\"));
    Places {
        favorites: favorites(&home),
        locations: drives(),
        home,
    }
}

fn favorites(home: &std::path::Path) -> Vec<Place> {
    let home_name = home
        .file_name()
        .map_or_else(|| "Home".into(), |n| n.to_string_lossy().into_owned());
    let mut out = vec![Place {
        name: home_name,
        path: home.to_path_buf(),
    }];
    let candidates = [
        ("Desktop", dirs::desktop_dir()),
        ("Documents", dirs::document_dir()),
        ("Downloads", dirs::download_dir()),
        ("Pictures", dirs::picture_dir()),
        ("Videos", dirs::video_dir()),
        ("Music", dirs::audio_dir()),
    ];
    out.extend(candidates.into_iter().filter_map(|(name, path)| {
        let path = path?;
        path.is_dir().then_some(Place {
            name: name.into(),
            path,
        })
    }));
    out
}

/// `GetLogicalDrives` returns a bitmask, bit 0 = `A:`, bit 1 = `B:`, and so on.
fn drives() -> Vec<Place> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| {
            let letter = (b'A' + bit as u8) as char;
            Place {
                name: format!("{letter}:"),
                path: PathBuf::from(format!("{letter}:\\")),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_home_favorite() {
        let p = places();
        assert_eq!(p.favorites[0].path, p.home);
    }

    #[test]
    fn at_least_the_boot_drive_is_listed() {
        let d = drives();
        assert!(!d.is_empty());
        assert!(d.iter().all(|p| p.name.ends_with(':')));
    }
}
