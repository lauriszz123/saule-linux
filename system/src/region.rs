//! The country or region the computer is used in, and how dates, times,
//! numbers, money and paper are written there, for Linux apps. The apps'
//! words stay English, the names of months and days among them.
//!
//! The installer's answer, or the one from Settings since, is kept in
//! `/data/system/region`: two letters (`LT`). The C library has the formats
//! in a locale (`lt_LT.UTF-8`), which has to be there before an app is told
//! of it: told of one that is missing, GTK, Perl and others complain and
//! take none at all. So it is made here, once, from Ubuntu's `locales`
//! package, which the system installs (`config/packages.list`), and only
//! then told, in `/run/saule/system/region`:
//!
//!   LT lt_LT.UTF-8    or   LT    for a region without one, or not yet
//!
//! The bridge tells the apps it opens (`../wayland/src/formats.rs`).

use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;

use crate::files;
use crate::tools::background;

const KEPT: &str = "/data/system/region";
const TOLD: &str = "region";
const SOURCES: &str = "/usr/share/i18n/locales";
const MADE: &str = "/usr/lib/locale";
const LOCALEDEF: &str = "/usr/bin/localedef";

/// Where a region's locale is not the one of its own letters twice
/// (`lt_LT`) or the only one there is: the language most is written in.
const LOCALES: &[(&str, &str)] = &[
    ("AS", "en_US"), ("AT", "de_AT"), ("AX", "fi_FI"), ("BE", "nl_BE"), ("BL", "fr_FR"), ("CA", "en_CA"),
    ("CH", "de_CH"), ("CN", "zh_CN"), ("CY", "el_CY"), ("DK", "da_DK"), ("DZ", "ar_DZ"), ("ET", "am_ET"),
    ("GB", "en_GB"), ("GF", "fr_FR"), ("GG", "en_GB"), ("GI", "en_GB"), ("GP", "fr_FR"), ("GU", "en_US"),
    ("HK", "en_HK"), ("IE", "en_IE"), ("IL", "he_IL"), ("IM", "en_GB"), ("IN", "en_IN"), ("IQ", "ar_IQ"),
    ("IR", "fa_IR"), ("JE", "en_GB"), ("KE", "sw_KE"), ("LK", "si_LK"), ("LU", "fr_LU"), ("MA", "ar_MA"),
    ("MC", "fr_FR"), ("MD", "ro_RO"), ("MF", "fr_FR"), ("MM", "my_MM"), ("MP", "en_US"), ("MQ", "fr_FR"),
    ("MX", "es_MX"), ("NG", "en_NG"), ("NO", "nb_NO"), ("NP", "ne_NP"), ("NZ", "en_NZ"), ("PE", "es_PE"),
    ("PH", "en_PH"), ("PK", "ur_PK"), ("PM", "fr_FR"), ("RE", "fr_FR"), ("SE", "sv_SE"), ("SG", "en_SG"),
    ("SJ", "nb_NO"), ("SM", "it_IT"), ("TW", "zh_TW"), ("UA", "uk_UA"), ("UM", "en_US"), ("US", "en_US"),
    ("VA", "it_IT"), ("VI", "en_US"), ("YT", "fr_FR"), ("ZA", "en_ZA"), ("ZM", "en_ZM"),
];

/// Of the time's part, what is words: English, from `en_US`.
const WORDS: &[&str] = &["abday", "day", "abmon", "mon", "ab_alt_mon", "alt_mon", "am_pm"];
/// What puts words of the region's language between the numbers: made of
/// its date and its time (`d_fmt`, `t_fmt`) instead.
const WHOLE: &[&str] = &["d_t_fmt", "date_fmt"];

pub fn start() {
    std::thread::spawn(settle);
}

/// `region LT`, from Settings.
pub fn ask(code: &str) {
    if !plain(code) {
        eprintln!("saule-system: region: `{code}` is none");
        return;
    }
    if let Err(error) = fs::write(format!("{KEPT}.part"), format!("{code}\n"))
        .and_then(|()| fs::rename(format!("{KEPT}.part"), KEPT))
    {
        eprintln!("saule-system: region: not kept: {error}");
        return;
    }
    start();
}

/// Say which region it is, and its locale once that is there. Also called
/// when the tools have been installed, which the locale is made with.
pub fn settle() {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(code) = kept(Path::new(KEPT)) else {
        return;
    };
    let locale = locale_of(&code, Path::new(SOURCES));
    let there = |locale: &String| {
        // Making it takes a moment, more on a netbook: the region at once.
        let folder = Path::new(MADE).join(format!("{locale}.utf8"));
        folder.join("LC_TIME").is_file() || {
            files::say(TOLD, std::slice::from_ref(&code));
            make(locale, &folder)
        }
    };
    match locale.filter(there) {
        Some(locale) => files::say(TOLD, &[format!("{code} {locale}.UTF-8")]),
        None => files::say(TOLD, &[code]),
    }
}

/// The language of the region's locale (`lt`), for Flatpak, whose
/// runtimes bring their locales by language.
pub fn language() -> Option<String> {
    let locale = locale_of(&kept(Path::new(KEPT))?, Path::new(SOURCES))?;
    Some(locale.split('_').next()?.to_string())
}

fn plain(code: &str) -> bool {
    code.len() == 2 && code.chars().all(|c| c.is_ascii_uppercase())
}

fn kept(file: &Path) -> Option<String> {
    let text = fs::read_to_string(file).ok()?;
    Some(text.trim().to_string()).filter(|code| plain(code))
}

/// The locale of the region `code` among `sources`: `lt_LT`.
fn locale_of(code: &str, sources: &Path) -> Option<String> {
    if let Some((_, locale)) = LOCALES.iter().find(|(region, _)| *region == code) {
        return sources.join(locale).is_file().then(|| locale.to_string());
    }
    let own = format!("{}_{code}", code.to_ascii_lowercase());
    if sources.join(&own).is_file() {
        return Some(own);
    }
    let end = format!("_{code}");
    let mut all: Vec<String> = fs::read_dir(sources)
        .ok()?
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(&end))
        .collect();
    all.sort();
    (!all.is_empty()).then(|| all.remove(0))
}

/// Make `locale` in `folder`: beside it first, so that one cut short is
/// never taken for a whole one.
fn make(locale: &str, folder: &Path) -> bool {
    if !Path::new(LOCALEDEF).exists() {
        return false;
    }
    let Some(source) = source(locale, Path::new(SOURCES)) else {
        return false;
    };
    let (part, text) = (folder.with_extension("part"), Path::new(files::FOLDER).join("region.locale"));
    let _ = fs::remove_dir_all(&part);
    let made = fs::write(&text, source).is_ok()
        && compile(&text, &part)
        && fs::rename(&part, folder).is_ok();
    let _ = fs::remove_file(&text);
    let _ = fs::remove_dir_all(&part);
    if !made {
        eprintln!("saule-system: region: the locale {locale} could not be made");
    }
    made
}

/// localedef's warnings about a source end it with 1 though the locale is
/// written: what counts is that it is there.
fn compile(source: &Path, to: &Path) -> bool {
    let _ = background(LOCALEDEF)
        .args(["-c", "--no-archive", "-f", "UTF-8", "-i"])
        .arg(source)
        .arg(to)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    to.join("LC_TIME").is_file() && to.join("LC_NUMERIC").is_file() && to.join("LC_MONETARY").is_file()
}

/// The source `localedef` makes the locale from: the region's own, with
/// the words of its dates in English.
fn source(locale: &str, sources: &Path) -> Option<String> {
    let (own, english) = (times(locale, sources, 0)?, times("en_US", sources, 0)?);
    let value = |name: &str| own.iter().find(|(n, _)| n == name).map(|(_, v)| v.trim().trim_matches('"').to_string());
    let (date, time) = (value("d_fmt")?, value("t_fmt")?);
    let mut out = String::from("comment_char %\nescape_char /\n\n");
    for part in [
        "LC_IDENTIFICATION", "LC_CTYPE", "LC_COLLATE", "LC_MONETARY", "LC_NUMERIC", "LC_MESSAGES",
        "LC_PAPER", "LC_NAME", "LC_ADDRESS", "LC_TELEPHONE", "LC_MEASUREMENT",
    ] {
        out += &format!("{part}\ncopy \"{locale}\"\nEND {part}\n\n");
    }
    out += "LC_TIME\n";
    for (name, value) in english.iter().filter(|(name, _)| WORDS.contains(&name.as_str())) {
        out += &format!("{name} {value}\n");
    }
    for (name, value) in &own {
        if !WORDS.contains(&name.as_str()) && !WHOLE.contains(&name.as_str()) {
            out += &format!("{name} {value}\n");
        }
    }
    out += &format!("d_t_fmt \"%a {date} {time}\"\ndate_fmt \"%a {date} {time} %Z\"\nEND LC_TIME\n");
    Some(out)
}

/// What `locale`'s source says of time, a name and its value (over several
/// lines, where it is), from the one it is copied from where it is a copy.
fn times(locale: &str, sources: &Path, deep: u8) -> Option<Vec<(String, String)>> {
    let text = fs::read(sources.join(locale)).ok()?;
    let text = String::from_utf8_lossy(&text);
    let mut out: Vec<(String, String)> = Vec::new();
    let mut inside = false;
    let mut goes_on = false;
    for line in text.lines() {
        match line.trim() {
            "LC_TIME" => inside = true,
            "END LC_TIME" => return Some(out),
            _ if !inside => {}
            "" => {}
            said if said.starts_with('%') && !goes_on => {}
            said => {
                if goes_on {
                    let last = out.last_mut()?;
                    last.1 += "\n";
                    last.1 += said;
                } else {
                    let (name, value) = said.split_once(char::is_whitespace)?;
                    if name == "copy" && deep < 4 {
                        return times(value.trim().trim_matches('"'), sources, deep + 1);
                    }
                    out.push((name.to_string(), value.trim().to_string()));
                }
                goes_on = said.ends_with('/');
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn a_region_is_two_letters() {
        assert!(plain("LT"));
        for wrong in ["", "lt", "LTU", "../", "L/"] {
            assert!(!plain(wrong), "{wrong}");
        }
    }

    /// Every region of the installer's list, with the locales of the
    /// computer this is built on, as Ubuntu's `locales` has them.
    #[test]
    fn every_region_s_locale_is_made_with_english_words_and_its_own_formats() {
        let sources = Path::new(SOURCES);
        let Ok(regions) = fs::read_to_string("/usr/share/zoneinfo/iso3166.tab") else { return };
        if !Path::new(LOCALEDEF).exists() || !sources.join("lt_LT").is_file() {
            return;
        }
        let work = std::env::temp_dir().join(format!("saule-region-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(&work).unwrap();
        let mut made = Vec::new();
        for code in regions.lines().filter(|line| !line.starts_with('#')).map(|line| &line[..2]) {
            let Some(locale) = locale_of(code, sources) else { continue };
            if made.contains(&locale) {
                continue;
            }
            let (text, to) = (work.join("source"), work.join(format!("{locale}.utf8")));
            fs::write(&text, source(&locale, sources).unwrap_or_else(|| panic!("{locale}"))).unwrap();
            // Not all of them compiled: a second each.
            if ["lt_LT", "de_DE", "en_US", "fa_IR", "ja_JP", "ar_DZ", "zh_TW"].contains(&locale.as_str()) {
                assert!(compile(&text, &to), "{locale}");
            }
            made.push(locale);
        }
        assert!(made.len() > 100, "{}", made.len());
        // Asked of the C library through Perl, which every Ubuntu has:
        // its own `date` has names of its own.
        let said = |locale: &str, asked: &str| {
            let out = Command::new("/usr/bin/perl")
                .args(["-CO", "-MPOSIX", "-e"])
                .arg(format!("setlocale(LC_TIME, ''); setlocale(LC_NUMERIC, ''); {asked}"))
                .env_remove("LC_ALL")
                .env("LANG", "C.UTF-8")
                .env("LOCPATH", &work)
                .envs(["LC_TIME", "LC_NUMERIC"].map(|name| (name, format!("{locale}.UTF-8"))))
                .output()
                .unwrap();
            assert!(out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap()
        };
        let day = |locale: &str, how: &str| said(locale, &format!("print strftime('{how}', gmtime(1798758000))"));
        assert_eq!(day("lt_LT", "%x %B %A"), "2026-12-31 December Thursday");
        assert_eq!(day("de_DE", "%x"), "31.12.2026");
        assert_eq!(day("en_US", "%x"), "12/31/2026");
        assert_eq!(day("lt_LT", "%c"), "Thu 2026-12-31 23:00:00");
        assert_eq!(said("lt_LT", "use locale; print 1234.5"), "1234,5");
        assert_eq!(said("zh_TW", "use locale; print 1234.5"), "1234.5");
        fs::remove_dir_all(&work).unwrap();
    }
}
