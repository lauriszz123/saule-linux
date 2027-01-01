//! Which of the person's folders is for what, as Linux apps look it up
//! (`~/.config/user-dirs.dirs`): GTK's file dialogs list Documents and
//! Downloads beside Home by it, browsers put downloads there, and a
//! Flatpak that may have the Downloads is given them. Other desktops write
//! it as a person signs in (`xdg-user-dirs`); without it Home was all
//! there was.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const FILE: &str = "user-dirs.dirs";

/// The folders as Files has them. Home itself stands for none: nobody has
/// a folder for templates, or one that is open to others.
/// Files makes the first three when it is first opened.
const FOLDERS: [(&str, &str); 8] = [
    ("DESKTOP", "Desktop"),
    ("DOCUMENTS", "Documents"),
    ("DOWNLOAD", "Downloads"),
    ("MUSIC", "Music"),
    ("PICTURES", "Pictures"),
    ("VIDEOS", "Movies"),
    ("TEMPLATES", ""),
    ("PUBLICSHARE", ""),
];

/// Say it for the person whose home this is, where nothing says it yet.
pub fn name() {
    let set = |name: &str| std::env::var_os(name).filter(|path| !path.is_empty()).map(PathBuf::from);
    let Some(home) = set("HOME") else {
        return;
    };
    let config = set("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
    if let Err(error) = write(&home, &config) {
        eprintln!("saule-wayland: the person's folders could not be named: {error}");
    }
}

fn write(home: &Path, config: &Path) -> std::io::Result<()> {
    fs::create_dir_all(config)?;
    // The person's own, or an app's for them, is kept.
    match fs::File::options().write(true).create_new(true).open(config.join(FILE)) {
        Ok(mut file) => {
            for (_, folder) in &FOLDERS[..3] {
                fs::create_dir_all(home.join(folder))?;
            }
            file.write_all(text(home).as_bytes())
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// A folder that is not there is not named: a dialog would list it and
/// then fail to open it.
fn text(home: &Path) -> String {
    let there = |folder: &str| if home.join(folder).is_dir() { folder.to_string() } else { String::new() };
    FOLDERS.iter().map(|(what, folder)| format!("XDG_{what}_DIR=\"$HOME/{}\"\n", there(folder))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_person_s_folders_are_named_once() {
        let home = std::env::temp_dir().join(format!("saule-folders-{}", std::process::id()));
        let config = home.join(".config");
        fs::create_dir_all(home.join("Movies")).unwrap();
        write(&home, &config).unwrap();
        let said = fs::read_to_string(config.join(FILE)).unwrap();
        assert!(said.contains("XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\nXDG_MUSIC_DIR=\"$HOME/\"\n"), "{said}");
        assert!(said.contains("XDG_VIDEOS_DIR=\"$HOME/Movies\"\nXDG_TEMPLATES_DIR=\"$HOME/\"\n"), "{said}");
        assert!(home.join("Downloads").is_dir() && !home.join("Music").exists());
        fs::write(config.join(FILE), "XDG_DOWNLOAD_DIR=\"$HOME/Atsisiuntimai\"\n").unwrap();
        write(&home, &config).unwrap();
        assert!(fs::read_to_string(config.join(FILE)).unwrap().contains("Atsisiuntimai"));
        fs::remove_dir_all(&home).unwrap();
    }
}
