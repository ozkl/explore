//! Sidebar shortcuts: home folders and mounted volumes.

use std::path::{Path, PathBuf};

use explore_platform::{Place, Places};

pub(crate) fn places() -> Places {
    let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    Places {
        favorites: favorites(&home),
        locations: volumes(Path::new("/Volumes")),
        home,
    }
}

fn favorites(home: &Path) -> Vec<Place> {
    let home_name = home
        .file_name()
        .map_or_else(|| "Home".into(), |n| n.to_string_lossy().into_owned());
    let mut out = vec![Place {
        name: home_name,
        path: home.to_path_buf(),
    }];
    let candidates = [
        ("Desktop", home.join("Desktop")),
        ("Documents", home.join("Documents")),
        ("Downloads", home.join("Downloads")),
        ("Pictures", home.join("Pictures")),
        ("Movies", home.join("Movies")),
        ("Music", home.join("Music")),
        ("Applications", PathBuf::from("/Applications")),
    ];
    out.extend(
        candidates
            .into_iter()
            .filter(|(_, path)| path.is_dir())
            .map(|(name, path)| Place {
                name: name.into(),
                path,
            }),
    );
    out
}

/// `/Volumes` lists every mount; the boot volume appears there as a symlink to `/`.
fn volumes(volumes_dir: &Path) -> Vec<Place> {
    let mut boot = None;
    let mut others = Vec::new();
    if let Ok(read) = std::fs::read_dir(volumes_dir) {
        for entry in read.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if path.canonicalize().is_ok_and(|p| p == Path::new("/")) {
                boot = Some(Place {
                    name,
                    path: PathBuf::from("/"),
                });
            } else {
                others.push(Place { name, path });
            }
        }
    }
    others.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let boot = boot.unwrap_or_else(|| Place {
        name: "Macintosh HD".into(),
        path: PathBuf::from("/"),
    });
    std::iter::once(boot).chain(others).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_home_and_a_boot_volume() {
        let p = places();
        assert_eq!(p.favorites[0].path, p.home);
        assert_eq!(p.locations[0].path, Path::new("/"));
        assert!(p.favorites.iter().all(|f| f.path.is_dir()));
    }

    #[test]
    fn missing_volumes_dir_still_yields_the_root() {
        let v = volumes(Path::new("/definitely/not/here"));
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].path, Path::new("/"));
    }
}
