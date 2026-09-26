//! Sidebar shortcuts: XDG user folders and mounted volumes.

use std::path::{Path, PathBuf};

use explore_platform::{Place, Places};

pub(crate) fn places() -> Places {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    Places {
        favorites: favorites(&home),
        locations: read_mounts("/proc/mounts").unwrap_or_else(|| vec![root_place()]),
        home,
    }
}

fn root_place() -> Place {
    Place {
        name: "Filesystem".into(),
        path: PathBuf::from("/"),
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

/// Mounts worth showing as their own sidebar entry: the root filesystem, plus removable
/// media under the conventional `/media` and `/run/media` mount points. Everything else
/// (proc, sysfs, tmpfs, bind mounts, container overlays, ...) would just be noise.
fn interesting_mount(mount_point: &str, fs_type: &str) -> bool {
    if mount_point == "/" {
        return true;
    }
    let pseudo = matches!(
        fs_type,
        "proc"
            | "sysfs"
            | "devtmpfs"
            | "devpts"
            | "tmpfs"
            | "cgroup"
            | "cgroup2"
            | "overlay"
            | "squashfs"
            | "autofs"
            | "debugfs"
            | "tracefs"
            | "securityfs"
            | "pstore"
            | "bpf"
            | "mqueue"
            | "hugetlbfs"
            | "configfs"
            | "fusectl"
            | "binfmt_misc"
            | "rpc_pipefs"
    );
    !pseudo && (mount_point.starts_with("/media/") || mount_point.starts_with("/run/media/"))
}

/// `/proc/mounts` fields are space-separated; a mount point can contain octal-escaped
/// characters (`\040` for a space) which we unescape.
fn unescape_octal(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && let Ok(code) = u8::from_str_radix(&s[i + 1..i + 4], 8)
        {
            out.push(code as char);
            i += 4;
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn parse_mounts(contents: &str) -> Vec<Place> {
    let mut root = None;
    let mut others = Vec::new();
    for line in contents.lines() {
        let mut fields = line.split_whitespace();
        let (Some(_device), Some(mount_point), Some(fs_type)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if !interesting_mount(mount_point, fs_type) {
            continue;
        }
        let mount_point = unescape_octal(mount_point);
        let name = if mount_point == "/" {
            "Filesystem".to_string()
        } else {
            Path::new(&mount_point)
                .file_name()
                .map_or_else(|| mount_point.clone(), |n| n.to_string_lossy().into_owned())
        };
        let place = Place {
            name,
            path: PathBuf::from(&mount_point),
        };
        if mount_point == "/" {
            root = Some(place);
        } else {
            others.push(place);
        }
    }
    others.sort_by_key(|p| p.name.to_lowercase());
    std::iter::once(root.unwrap_or_else(root_place))
        .chain(others)
        .collect()
}

fn read_mounts(path: &str) -> Option<Vec<Place>> {
    Some(parse_mounts(&std::fs::read_to_string(path).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_home_favorite() {
        let p = places();
        assert_eq!(p.favorites[0].path, p.home);
        assert!(p.favorites.iter().all(|f| f.path.is_dir()));
    }

    #[test]
    fn root_is_always_first_and_pseudo_filesystems_are_skipped() {
        let mounts = "\
proc /proc proc rw,nosuid,nodev,noexec,relatime 0 0
/dev/sda2 / ext4 rw,relatime 0 0
tmpfs /run tmpfs rw,nosuid,nodev 0 0
/dev/sdb1 /media/alp/Backup\\040Drive ext4 rw,nosuid,nodev 0 0
/dev/sdc1 /run/media/alp/USB vfat rw,nosuid,nodev 0 0
";
        let places = parse_mounts(mounts);
        assert_eq!(places[0].path, Path::new("/"));
        let names: Vec<_> = places.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"Backup Drive"), "{names:?}");
        assert!(names.contains(&"USB"), "{names:?}");
        assert_eq!(places.len(), 3, "proc and the tmpfs bind mount are skipped");
    }

    #[test]
    fn missing_mounts_file_still_yields_the_root() {
        assert!(read_mounts("/definitely/not/here").is_none());
        assert!(!places().locations.is_empty());
    }
}
