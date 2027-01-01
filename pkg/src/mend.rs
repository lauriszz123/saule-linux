//! What an older pkg left undone. Before pkg read a package's install
//! script for more than its plain links (`script.rs`) and made the caches
//! Ubuntu's own would (`after.rs`), LibreOffice did not start, Wine had no
//! commands and apps no icons; an update of the system brings a newer pkg,
//! and what is installed already stays as it was. `pkg mend` does that work
//! for it, once: the service runs it after an update, and nobody has to take
//! an app away and install it again.
//!
//! A package this pkg has put in place has a file in `links` (`put`),
//! empty where its script makes none: one without is an older pkg's. Its
//! script is not on the disk, so the start of its file, where the script
//! is, is asked of the archive, a few kilobytes. That says only which
//! packages have something left to do: for those the whole file is
//! downloaded and checked as for an install, and the script read from it.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::PathBuf;

use crate::after::{self, Settings, Touched};
use crate::db::Db;
use crate::index::Index;
use crate::layout::Layout;
use crate::resolve::COMPANIONS;
use crate::{archive, deb, finish, hold, install, need_root, script, sources, update, Options, Source};

/// Made once what needs no network is done; `HALF` in it where the scripts'
/// work was begun and its end never came (the computer was turned off).
fn mark(layout: &Layout) -> PathBuf {
    layout.state().join("mended")
}

const HALF: &str = "half\n";

/// The packages an older pkg installed.
fn older(layout: &Layout, db: &Db) -> Vec<String> {
    db.installed.keys().filter(|name| !after::has_links(layout, name)).cloned().collect()
}

pub fn mend(layout: &Layout, options: &Options) -> io::Result<()> {
    if options.root.is_none() {
        need_root(layout)?;
    }
    if !layout.state().join("installed").exists() {
        return Ok(());
    }
    let marked = fs::read_to_string(mark(layout)).ok();
    if marked.as_deref().is_none_or(|text| text == HALF) {
        let _held = hold(layout);
        let db = Db::open(&layout.state());
        if marked.is_some() || !older(layout, &db).is_empty() {
            let mut touched = everything(&db);
            // What an older pkg took away hid the image's own for good.
            touched.gone = after::hidden(layout);
            finish(layout, &db, touched)?;
        }
        fs::write(mark(layout), "")?;
    }
    if older(layout, &Db::open(&layout.state())).is_empty() {
        return Ok(());
    }
    let (index, source) = match &options.from {
        Some(dir) => (crate::load(&dir.join("index"))?, Source::Folder(dir.clone())),
        None => {
            // Files the lists of before the update name may be gone.
            update(layout, false)?;
            (archive(layout)?, Source::Archive)
        }
    };
    let companions = bring_companions(layout, &index, options);
    let scripts = do_scripts(layout, &index, &source);
    companions.and(scripts)
}

/// Every installed package's files, for the caches made of them.
fn everything(db: &Db) -> Touched {
    let mut touched = Touched::default();
    for name in db.installed.keys() {
        touched.add(&db.files(name));
    }
    touched
}

/// What belongs with a package that is installed, and an older pkg did not
/// bring (`COMPANIONS`).
fn absent(index: &Index, db: &Db) -> Vec<String> {
    COMPANIONS
        .iter()
        .filter(|(with, companion)| {
            db.installed.contains_key(*with) && !db.installed.contains_key(*companion) && index.get(companion).is_some()
        })
        .map(|(_, companion)| companion.to_string())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn bring_companions(layout: &Layout, index: &Index, options: &Options) -> io::Result<()> {
    let wanted = absent(index, &Db::open(&layout.state()));
    if wanted.is_empty() {
        return Ok(());
    }
    install(
        layout,
        &Options { root: options.root.clone(), from: options.from.clone(), yes: true, all: false, progress: false, words: wanted.clone() },
    )?;
    // Nobody asked for them: they go with what needs them.
    let _held = hold(layout);
    let mut db = Db::open(&layout.state());
    for name in &wanted {
        if let Some(installed) = db.installed.get_mut(name) {
            installed.asked = false;
        }
    }
    db.save()
}

/// What the install scripts of an older pkg's packages put in place.
fn do_scripts(layout: &Layout, index: &Index, source: &Source) -> io::Result<()> {
    let mut wrong = None;
    let mut files = Vec::new();
    for name in older(layout, &Db::open(&layout.state())) {
        // Not to be had any more, or a file's from elsewhere.
        let Some(p) = index.get(&name) else {
            after::keep_links(layout, &name, &[])?;
            continue;
        };
        let file = source.head(layout, p).and_then(|control| {
            let script = deb::control_file(&control, "postinst").unwrap_or_default();
            if script::read(&script) == script::Said::default() {
                return Ok(None);
            }
            source.file(layout, p).map(Some)
        });
        match file {
            Ok(None) => after::keep_links(layout, &name, &[])?,
            Ok(Some(file)) => files.push((p, file)),
            // The rest another time.
            Err(error) => {
                wrong = Some(error);
                break;
            }
        }
    }
    let _held = hold(layout);
    // As it is now: something may have been installed or taken away since.
    let db = Db::open(&layout.state());
    fs::write(mark(layout), HALF)?;
    let (mut settings, mut touched) = (Settings::open(layout), Touched::default());
    for (p, file) in files {
        let old = db.installed.contains_key(&p.name) && !after::has_links(layout, &p.name);
        if old {
            let control = deb::control_of(&file)?;
            let script = deb::control_file(&control, "postinst").unwrap_or_default();
            let said = script::read(&script);
            let mut made = after::copy_settings(layout, &mut settings, &said.settings);
            settings.save()?;
            made.extend(after::put_icons(layout, &said.icons));
            made.extend(after::put_copies(layout, &said.copies));
            sources::keep(layout, &p.name, &script)?;
            let mut all = db.files(&p.name);
            let had: HashSet<PathBuf> = all.iter().cloned().collect();
            all.extend(made.iter().filter(|at| !had.contains(*at)).cloned());
            db.set_files(&p.name, &all)?;
            touched.add(&made);
            after::keep_links(layout, &p.name, &said.links)?;
        }
        source.forget(layout, p);
    }
    finish(layout, &db, touched)?;
    fs::write(mark(layout), "")?;
    wrong.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Installed;
    use crate::index::compact;
    use crate::index::{needs, Package};
    use std::path::Path;

    fn tar(files: &[(&str, &str)]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, text) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(text.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, name, text.as_bytes()).unwrap();
        }
        builder.into_inner().unwrap()
    }

    /// A package's file in `folder`, and its line for the index there.
    fn package(folder: &Path, name: &str, script: &str, files: &[(&str, &str)]) -> String {
        let mut ar = b"!<arch>\n".to_vec();
        for (member, body) in [
            ("debian-binary", b"2.0\n".to_vec()),
            ("control.tar", tar(&[("./control", name), ("./postinst", script)])),
            ("data.tar", tar(files)),
        ] {
            ar.extend(format!("{member:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", 0, 0, 0, 100644, body.len()).bytes());
            ar.extend(body);
        }
        fs::write(folder.join(format!("{name}.deb")), &ar).unwrap();
        compact(&Package {
            name: name.into(),
            version: "1".into(),
            depends: needs(""),
            filename: format!("{name}.deb"),
            sha256: crate::net::sha256(&ar),
            size: ar.len() as u64,
            ..Package::default()
        }) + "\n"
    }

    #[test]
    fn what_an_older_pkg_left_undone_is_done_once() {
        let root = std::env::temp_dir().join(format!("pkg-mend-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (debs, disk) = (root.join("debs"), root.join("disk"));
        fs::create_dir_all(&debs).unwrap();
        // As LibreOffice and Wine come: a settings file to copy, a command
        // to link, and a library that has nothing to do.
        let index = [
            package(
                &debs,
                "office",
                "ucf --three-way /usr/lib/office/registry.xcu /etc/office/registry.xcu\n",
                &[("usr/lib/office/registry.xcu", "settings")],
            ),
            package(
                &debs,
                "wine",
                "update-alternatives --install /usr/bin/wine wine /usr/bin/wine-stable 50\n",
                &[("usr/bin/wine-stable", "program")],
            ),
            package(&debs, "libepoxy0", "ldconfig\n", &[("usr/lib/libepoxy.so.0", "")]),
            package(&debs, "libegl1", "", &[("usr/lib/libEGL.so.1", "")]),
        ];
        fs::write(debs.join("index"), index.concat()).unwrap();
        let options = |words: &[&str]| Options {
            root: Some(disk.clone()),
            from: Some(debs.clone()),
            yes: true,
            all: false,
            progress: false,
            words: words.iter().map(|word| word.to_string()).collect(),
        };
        let layout = Layout::into(&disk);
        // The disk as the older pkg left it: the files alone.
        let mut db = Db::open(&layout.state());
        for (name, file) in [("office", "lib/office/registry.xcu"), ("wine", "bin/wine-stable"), ("libepoxy0", "lib/libepoxy.so.0"), ("local", "bin/local")] {
            let at = layout.usr.join(file);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::write(&at, "x").unwrap();
            db.installed.insert(name.into(), Installed { version: "1".into(), asked: true });
            db.set_files(name, &[at]).unwrap();
        }
        db.save().unwrap();

        mend(&layout, &options(&[])).unwrap();
        let settings = layout.etc.join("office/registry.xcu");
        assert!(settings.is_file());
        assert_eq!(fs::read_link(layout.usr.join("bin/wine")).unwrap(), Path::new("/usr/bin/wine-stable"));
        let db = Db::open(&layout.state());
        assert!(db.files("office").contains(&settings), "goes with its package");
        assert!(!db.installed["libegl1"].asked, "what belongs with it comes, asked for by nobody");
        assert!(db.installed["wine"].asked);

        // Once: what the person changes or takes away after that is theirs.
        fs::remove_file(&settings).unwrap();
        fs::remove_dir_all(&debs).unwrap();
        mend(&layout, &options(&[])).unwrap();
        assert!(!settings.exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn what_this_pkg_installs_needs_no_mending() {
        let root = std::env::temp_dir().join(format!("pkg-mend-new-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (debs, disk) = (root.join("debs"), root.join("disk"));
        fs::create_dir_all(&debs).unwrap();
        fs::write(debs.join("index"), package(&debs, "plain", "", &[("usr/bin/plain", "")])).unwrap();
        let layout = Layout::into(&disk);
        let options = Options { root: Some(disk.clone()), from: Some(debs), yes: true, all: false, progress: false, words: vec!["plain".into()] };
        install(&layout, &options).unwrap();
        assert!(older(&layout, &Db::open(&layout.state())).is_empty());
        let _ = fs::remove_dir_all(root);
    }
}
