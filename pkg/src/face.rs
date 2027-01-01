//! What a downloaded package's app looks like, before it is installed: the
//! name and the picture its desktop entry gives, for the App Store to ask
//! with (`pkg face FILE.deb OUT.png`).
//!
//! The package is read through once, and what may be the picture kept on
//! the way: a package's files come in no useful order, and Chrome's are
//! 400 MB unpacked. Only where the entry names a file nothing suggested is
//! it read a second time.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::{deb, script};

/// No app's picture or entry is near as large; and what is kept of a whole
/// package, on a tablet with 1 GB.
const MOST_PICTURE: u64 = 2 << 20;
const MOST_ENTRY: u64 = 256 << 10;
const MOST_KEPT: usize = 24 << 20;

/// Where an app's entry, or a link to it, is.
const ENTRIES: &str = "/usr/share/applications";

/// A picture this large is sharp where it is shown.
const ENOUGH: u32 = 128;

pub struct Face {
    pub name: String,
    /// The picture's file, and whether it is an SVG.
    pub picture: Option<(Vec<u8>, bool)>,
}

/// What is kept of a package's files as they go by.
#[derive(Default)]
struct Kept {
    entries: Vec<(PathBuf, String)>,
    pictures: HashMap<PathBuf, Vec<u8>>,
    links: HashMap<PathBuf, PathBuf>,
    bytes: usize,
}

impl Kept {
    fn read(&mut self, file: &Path, wanted: &dyn Fn(&Path) -> bool) -> io::Result<()> {
        deb::look(file, &mut |path, link, size, from| {
            let ending = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            // Discord's is a link there, to a file in a folder of its own.
            let entry = ending == "desktop";
            if let Some(link) = link {
                if entry || wanted(path) {
                    self.links.insert(path.to_path_buf(), plain(&path.parent().unwrap_or(Path::new("/")).join(link)));
                }
            } else if entry && size <= MOST_ENTRY {
                let mut text = Vec::new();
                from.read_to_end(&mut text)?;
                self.entries.push((path.to_path_buf(), String::from_utf8_lossy(&text).into_owned()));
            } else if size <= MOST_PICTURE && self.bytes + size as usize <= MOST_KEPT && wanted(path) {
                let mut picture = Vec::new();
                from.read_to_end(&mut picture)?;
                self.bytes += picture.len();
                self.pictures.insert(path.to_path_buf(), picture);
            }
            Ok(())
        })
    }

    /// The picture at `path`, by way of its links.
    fn picture(&self, path: &Path) -> Option<&Vec<u8>> {
        let mut at = path;
        for _ in 0..8 {
            if let Some(picture) = self.pictures.get(at) {
                return Some(picture);
            }
            at = self.links.get(at)?;
        }
        None
    }
}

pub fn of(file: &Path) -> io::Result<Option<Face>> {
    let control = deb::control_of(file)?;
    let said = script::read(&deb::control_file(&control, "postinst").unwrap_or_default());
    let package = deb::control_file(&control, "control")
        .and_then(|text| text.lines().find_map(|l| l.strip_prefix("Package:").map(|n| n.trim().to_string())))
        .unwrap_or_default();
    let maybe = |path: &Path| {
        is_picture(path)
            && (themed(path) || stem(path) == package || said.icons.iter().any(|(of, _)| stands_for(of, path)))
    };
    let mut kept = Kept::default();
    kept.read(file, &maybe)?;
    kept.entries.sort();
    let listed = |path: &Path| {
        let linked = kept.links.iter().any(|(from, to)| from.starts_with(ENTRIES) && to == path);
        path.starts_with(ENTRIES) || linked
    };
    let Some((name, icon)) = kept.entries.iter().filter(|(path, _)| listed(path)).find_map(|(_, text)| shown(text)) else {
        return Ok(None);
    };
    // The names and files it may go by, by what the entry says.
    let given = Path::new(&icon);
    let fits = |path: &Path| {
        if given.is_absolute() {
            return path == given;
        }
        let name = icon.trim_end_matches(".png").trim_end_matches(".svg");
        (themed(path) && stem(path) == name)
            || said.icons.iter().any(|(of, called)| called == name && stands_for(of, path))
    };
    let mut picture = best(&kept, &fits);
    if picture.is_none() {
        // A file of the app's own, or what a link goes to.
        let wanted: Vec<PathBuf> = kept
            .links
            .iter()
            .filter(|(from, _)| fits(from))
            .map(|(_, to)| to.clone())
            .chain(given.is_absolute().then(|| given.to_path_buf()))
            .collect();
        if !wanted.is_empty() {
            let links = std::mem::take(&mut kept.links);
            kept = Kept { links, ..Kept::default() };
            kept.read(file, &|path| wanted.iter().any(|w| w == path))?;
            picture = best(&kept, &fits);
        }
    }
    let picture = picture.or_else(|| best(&kept, &|path| stem(path) == package));
    Ok(Some(Face { name, picture }))
}

/// The best of the pictures that fit: a PNG no larger than it need be, the
/// largest there is otherwise; an SVG rather than a small one.
fn best(kept: &Kept, fits: &dyn Fn(&Path) -> bool) -> Option<(Vec<u8>, bool)> {
    kept.pictures
        .keys()
        .chain(kept.links.keys())
        .filter(|path| fits(path))
        .filter_map(|path| kept.picture(path))
        .filter_map(|bytes| match png_size(bytes) {
            Some(size) if size >= ENOUGH => Some(((3, u32::MAX - size), bytes, false)),
            Some(size) => Some(((1, size), bytes, false)),
            None => is_svg(bytes).then_some(((2, 0), bytes, true)),
        })
        .max_by_key(|(rank, _, _)| *rank)
        .map(|(_, bytes, svg)| (bytes.clone(), svg))
}

/// The name and icon of an entry that is an app to be shown.
fn shown(text: &str) -> Option<(String, String)> {
    let (mut name, mut icon) = (None, String::new());
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
        } else if let (true, Some((key, value))) = (inside, line.split_once('=')) {
            let value = value.trim();
            match key.trim() {
                "Name" => name = Some(value.to_string()),
                "Icon" => icon = value.to_string(),
                "NoDisplay" | "Hidden" if value == "true" => return None,
                "Type" if value != "Application" => return None,
                _ => {}
            }
        }
    }
    name.filter(|n| !n.is_empty()).map(|n| (n, icon))
}

fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "png" || e == "svg")
}

fn is_svg(bytes: &[u8]) -> bool {
    bytes.windows(4).take(4096).any(|w| w == b"<svg")
}

/// Where the desktop looks for apps' icons.
fn themed(path: &Path) -> bool {
    path.starts_with("/usr/share/pixmaps")
        || (path.starts_with("/usr/share/icons/hicolor") && path.parent().is_some_and(|p| p.ends_with("apps")))
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// Whether `path` is `pattern`, which may have one `*` in it.
fn stands_for(pattern: &str, path: &Path) -> bool {
    let path = path.to_string_lossy();
    match pattern.split_once('*') {
        None => path == pattern,
        Some((start, end)) => path.len() >= start.len() + end.len() && path.starts_with(start) && path.ends_with(end),
    }
}

/// The side of a PNG, the longer one.
fn png_size(bytes: &[u8]) -> Option<u32> {
    let side = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    (bytes.starts_with(b"\x89PNG\r\n\x1a\n")).then(|| Some(side(16)?.max(side(20)?)))?
}

/// `path` without `.` and `..`.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::from("/");
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::Normal(part) => out.push(part),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(side: u32) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        out.extend(side.to_be_bytes());
        out.extend(side.to_be_bytes());
        out
    }

    /// A `.deb` of these files (a link where its text starts `-> `).
    fn package(name: &str, script: &str, files: &[(&str, Vec<u8>)]) -> PathBuf {
        let tar = |files: &[(&str, Vec<u8>)]| {
            let mut tar = tar::Builder::new(Vec::new());
            for (path, bytes) in files {
                let mut head = tar::Header::new_gnu();
                head.set_mode(0o644);
                if let Some(to) = bytes.strip_prefix(b"-> ") {
                    head.set_entry_type(tar::EntryType::Symlink);
                    head.set_size(0);
                    tar.append_link(&mut head, path, std::str::from_utf8(to).unwrap()).unwrap();
                } else {
                    head.set_size(bytes.len() as u64);
                    tar.append_data(&mut head, path, bytes.as_slice()).unwrap();
                }
            }
            tar.into_inner().unwrap()
        };
        let control = tar(&[
            ("control", format!("Package: {name}\nVersion: 1\n").into_bytes()),
            ("postinst", script.as_bytes().to_vec()),
        ]);
        let mut deb = b"!<arch>\n".to_vec();
        for (member, bytes) in [("debian-binary", b"2.0\n".to_vec()), ("control.tar", control), ("data.tar", tar(files))] {
            deb.extend(format!("{member:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", 0, 0, 0, 644, bytes.len()).bytes());
            deb.extend(&bytes);
            if bytes.len() % 2 == 1 {
                deb.push(b'\n');
            }
        }
        let file = std::env::temp_dir().join(format!("saule-face-{name}-{}.deb", std::process::id()));
        std::fs::write(&file, deb).unwrap();
        file
    }

    fn face(name: &str, script: &str, files: &[(&str, Vec<u8>)]) -> Face {
        let file = package(name, script, files);
        let face = of(&file).unwrap().unwrap();
        std::fs::remove_file(file).unwrap();
        face
    }

    const ENTRY: &[u8] = b"[Desktop Entry]\nType=Application\nName=Signal\nIcon=signal\n[Desktop Action x]\nName=New\n";

    #[test]
    fn an_app_s_name_and_icon_come_from_its_package() {
        let found = face("signal-desktop", "", &[
            ("./usr/share/icons/hicolor/16x16/apps/signal.png", png(16)),
            ("./usr/share/icons/hicolor/1024x1024/apps/signal.png", png(1024)),
            ("./usr/share/icons/hicolor/256x256/apps/signal.png", png(256)),
            ("./usr/share/icons/hicolor/256x256/apps/other.png", png(128)),
            ("./usr/share/applications/signal.desktop", ENTRY.to_vec()),
        ]);
        assert_eq!(found.name, "Signal");
        assert_eq!(found.picture, Some((png(256), false)));
    }

    #[test]
    fn a_link_to_a_picture_and_a_file_of_the_app_s_own_are_followed() {
        let found = face("discord", "", &[
            ("./usr/share/pixmaps/signal.png", b"-> ../signal/big/app.png".to_vec()),
            ("./usr/share/signal/big/app.png", png(512)),
            ("./usr/share/applications/signal.desktop", ENTRY.to_vec()),
        ]);
        assert_eq!(found.picture, Some((png(512), false)));
        let found = face("discord-linked", "", &[
            ("./usr/share/signal/signal.desktop", ENTRY.to_vec()),
            ("./usr/share/signal/template.desktop", b"[Desktop Entry]\nName=A\n".to_vec()),
            ("./usr/share/applications/signal.desktop", b"-> ../signal/signal.desktop".to_vec()),
        ]);
        assert_eq!(found.name, "Signal");
        let own = b"[Desktop Entry]\nName=Tool\nIcon=/opt/Tool/tool logo.png\n".to_vec();
        let found = face("tool", "", &[("./opt/Tool/tool logo.png", png(300)), ("./usr/share/applications/t.desktop", own)]);
        assert_eq!((found.name.as_str(), found.picture), ("Tool", Some((png(300), false))));
    }

    #[test]
    fn what_the_install_script_makes_the_icon_is_it() {
        let script = "for icon in /opt/x/logo_*.png; do\n  size=\"${icon##*/logo_}\"\n  xdg-icon-resource install --size \"${size%.png}\" \"$icon\" \"signal\"\ndone\n";
        let found = face("x-stable", script, &[
            ("./opt/x/logo_64.png", png(64)),
            ("./opt/x/logo_128.png", png(128)),
            ("./usr/share/applications/signal.desktop", ENTRY.to_vec()),
        ]);
        assert_eq!(found.picture, Some((png(128), false)));
    }

    #[test]
    fn an_svg_rather_than_a_small_picture_and_nothing_for_no_app() {
        let svg = b"<?xml version=\"1.0\"?><svg/>".to_vec();
        let found = face("s", "", &[
            ("./usr/share/icons/hicolor/scalable/apps/signal.svg", svg.clone()),
            ("./usr/share/icons/hicolor/48x48/apps/signal.png", png(48)),
            ("./usr/share/applications/signal.desktop", ENTRY.to_vec()),
        ]);
        assert_eq!(found.picture, Some((svg, true)));
        let file = package("library", "", &[("./usr/lib/x.so", vec![1])]);
        assert!(of(&file).unwrap().is_none());
        std::fs::remove_file(file).unwrap();
    }
}
