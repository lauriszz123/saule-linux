//! Ubuntu's catalog: the archive's DEP-11 files (YAML, a document an app),
//! read a document at a time as they are unpacked. Only the parts an app's
//! page shows are read, and only the untranslated (`C`) words.

use std::io::BufRead;

use super::entry::Entry;

/// The archive's components with desktop apps.
pub const COMPONENTS: [&str; 2] = ["main", "universe"];

pub fn components_url(archive: &str, release: &str, component: &str) -> String {
    format!("{archive}/dists/{release}/{component}/dep11/Components-amd64.yml.gz")
}

pub fn icons_url(archive: &str, release: &str, component: &str) -> String {
    format!("{archive}/dists/{release}/{component}/dep11/icons-64x64.tar.gz")
}

/// Each desktop application in a DEP-11 file, as it is read. An icon or
/// screenshot on Ubuntu's media server is given as its whole address; an
/// icon only in the archive's icon file as `cached:NAME`.
pub fn read(from: impl BufRead, mut each: impl FnMut(Entry)) {
    let mut lines: Vec<String> = Vec::new();
    let mut media = String::new();
    for line in from.lines().map_while(Result::ok) {
        if line == "---" {
            document(&lines, &mut media, &mut each);
            lines.clear();
        } else {
            lines.push(line);
        }
    }
    document(&lines, &mut media, &mut each);
}

fn document(lines: &[String], media: &mut String, each: &mut impl FnMut(Entry)) {
    if let Some(base) = lines.iter().find_map(|l| l.strip_prefix("MediaBaseUrl: ")) {
        *media = base.trim().trim_end_matches('/').to_string();
        return;
    }
    if !lines.iter().any(|l| l == "Type: desktop-application") {
        return;
    }
    let mut entry = Entry::default();
    let mut i = 0;
    while i < lines.len() {
        let line = &lines[i];
        let Some((key, value)) = line
            .split_once(':')
            .filter(|_| !line.starts_with(' ') && !line.starts_with('-'))
        else {
            i += 1;
            continue;
        };
        // The block under this key: its lines, indented or list items.
        let mut end = i + 1;
        while end < lines.len() && (lines[end].starts_with(' ') || lines[end].starts_with('-')) {
            end += 1;
        }
        let block = &lines[i + 1..end];
        let value = value.trim();
        match key {
            "ID" => entry.id = value.trim_end_matches(".desktop").to_string(),
            "Package" => entry.deb = value.to_string(),
            "ProjectLicense" => entry.license = value.to_string(),
            "Name" => entry.name = untranslated(block).join(" "),
            "Summary" => entry.summary = untranslated(block).join(" "),
            "Description" => entry.description = paragraphs(&untranslated(block).join("\n")),
            "Categories" => entry.categories = items(block),
            "Keywords" => entry.keywords = keywords(block),
            "Developer" => entry.developer = developer(block),
            "DeveloperName" => entry.developer = untranslated(block).join(" "),
            "Url" => {
                entry.homepage = block
                    .iter()
                    .find_map(|l| l.trim().strip_prefix("homepage: "))
                    .unwrap_or_default()
                    .to_string()
            }
            "Icon" => entry.icon = icon(block, media),
            "Screenshots" => entry.screenshots = screenshots(block, media),
            "Releases" => {
                entry.version = block
                    .iter()
                    .find_map(|l| l.strip_prefix("- version: "))
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            }
            "Provides" => {}
            _ => {}
        }
        i = end;
    }
    if !entry.id.is_empty() && !entry.deb.is_empty() && !entry.name.is_empty() {
        each(entry);
    }
}

/// A translated field's `C:` value: on its own line (`  C: Picmi`) or a
/// folded block under it (`  C: >-` and the lines indented further).
fn untranslated(block: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in block {
        if let Some(value) = line.strip_prefix("  C: ") {
            let value = value.trim();
            if value == ">-" || value == "|-" || value == ">" || value == "|" {
                inside = true;
            } else {
                out.push(unquote(value));
                return out;
            }
        } else if inside {
            match line.strip_prefix("    ") {
                Some(text) => out.push(text.to_string()),
                None => break,
            }
        }
    }
    out
}

/// YAML's quotes taken away (`'It''s'`, `"a \"b\""`).
fn unquote(value: &str) -> String {
    if value.len() >= 2 && value.starts_with('\'') && value.ends_with('\'') {
        value[1..value.len() - 1].replace("''", "'")
    } else if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        value[1..value.len() - 1].replace("\\\"", "\"")
    } else {
        value.to_string()
    }
}

/// A description's `<p>` and `<li>`, as paragraphs.
fn paragraphs(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        let Some(close) = rest[open..].find('>') else {
            break;
        };
        let tag = &rest[open + 1..open + close];
        rest = &rest[open + close + 1..];
        let (prefix, end) = match tag {
            "p" => ("", "</p>"),
            "li" => ("• ", "</li>"),
            _ => continue,
        };
        let Some(stop) = rest.find(end) else { break };
        let text = super::xml::squeeze(&super::xml::unescape(&strip_tags(&rest[..stop])));
        if !text.is_empty() {
            out.push(format!("{prefix}{text}"));
        }
        rest = &rest[stop + end.len()..];
    }
    out
}

/// Text with any tags inside it (`<em>`, `<code>`) taken out.
fn strip_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut inside = false;
    for c in text.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    out
}

/// A list's items (`- Game`).
fn items(block: &[String]) -> Vec<String> {
    block
        .iter()
        .filter_map(|l| l.strip_prefix("- "))
        .map(|v| unquote(v.trim()))
        .collect()
}

/// The `C:` keywords: the list under `  C:`.
fn keywords(block: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in block {
        if line == "  C:" {
            inside = true;
        } else if inside {
            match line.strip_prefix("  - ") {
                Some(word) => out.push(unquote(word.trim())),
                None => break,
            }
        }
    }
    out
}

/// `Developer:` / `  name:` / `    C: KDE`.
fn developer(block: &[String]) -> String {
    let mut inside = false;
    for line in block {
        if line == "  name:" {
            inside = true;
        } else if inside {
            return line
                .trim()
                .strip_prefix("C: ")
                .map(unquote)
                .unwrap_or_default();
        }
    }
    String::new()
}

/// The largest remote icon up to 128 pixels, on the media server; else
/// the 64-pixel one in the archive's icon file.
fn icon(block: &[String], media: &str) -> String {
    let mut best: Option<(u32, String)> = None;
    let mut cached = String::new();
    let mut section = "";
    let mut url = String::new();
    for line in block {
        match line.as_str() {
            "  cached:" => section = "cached",
            "  remote:" => section = "remote",
            _ if !line.starts_with("  - ") && !line.starts_with("    ") => section = "",
            _ => {}
        }
        let field = line.trim_start_matches(' ').trim_start_matches("- ");
        if section == "remote" {
            if let Some(u) = field.strip_prefix("url: ") {
                url = u.trim().to_string();
            } else if let Some(w) = field
                .strip_prefix("width: ")
                .and_then(|w| w.trim().parse::<u32>().ok())
            {
                if w <= 128 && best.as_ref().is_none_or(|(b, _)| w > *b) {
                    best = Some((w, url.clone()));
                }
            }
        } else if section == "cached" {
            if let Some(name) = field.strip_prefix("name: ") {
                url = name.trim().to_string();
            } else if field.trim() == "width: 64" {
                cached = url.clone();
            }
        }
    }
    match best {
        Some((_, path)) if !media.is_empty() => format!("{media}/{path}"),
        _ if !cached.is_empty() => format!("cached:{cached}"),
        _ => String::new(),
    }
}

/// Each screenshot's thumbnail nearest 752 pixels wide, and its source
/// picture for the larger (Ubuntu has no larger thumbnail), the default
/// first.
fn screenshots(block: &[String], media: &str) -> Vec<(String, String)> {
    let mut shots: Vec<(String, String)> = Vec::new();
    let mut thumbs: Vec<(u32, String)> = Vec::new();
    let mut source = String::new();
    let mut url = String::new();
    let mut in_source = false;
    let mut finish = |thumbs: &mut Vec<(u32, String)>, source: &mut String| {
        if let Some((_, small)) = thumbs.iter().min_by_key(|(w, _)| w.abs_diff(752)) {
            let large = if source.is_empty() {
                small.clone()
            } else {
                source.clone()
            };
            shots.push((format!("{media}/{small}"), format!("{media}/{large}")));
        }
        thumbs.clear();
        source.clear();
    };
    for line in block {
        if line.starts_with("- ") {
            finish(&mut thumbs, &mut source);
            in_source = false;
        }
        let field = line.trim_start_matches(' ').trim_start_matches("- ");
        if field.starts_with("source-image:") {
            in_source = true;
        } else if field.starts_with("thumbnails:") {
            in_source = false;
        } else if let Some(u) = field.strip_prefix("url: ") {
            if in_source {
                source = u.trim().to_string();
            } else {
                url = u.trim().to_string();
            }
        } else if let Some(w) = field
            .strip_prefix("width: ")
            .and_then(|w| w.trim().parse::<u32>().ok())
        {
            if !in_source {
                thumbs.push((w, url.clone()));
            }
        }
    }
    finish(&mut thumbs, &mut source);
    shots.truncate(8);
    shots
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICMI: &str = "---
File: DEP-11
Version: '1.0'
MediaBaseUrl: https://appstream.ubuntu.com/media/resolute
---
Type: desktop-application
ID: org.kde.picmi
Package: picmi
ProjectLicense: GPL-2.0+
Name:
  de: Picmi DE
  C: Picmi
Summary:
  C: Puzzle game based on number logic
Description:
  de: >-
    <p>Nein</p>
  C: >-
    <p>
          The goal is to reveal the hidden pattern
          in the board &amp; more.
        </p>
    <ul><li>One <em>player</em></li></ul>
Developer:
  id: org.kde
  name:
    C: KDE
Categories:
- Game
- LogicGame
Keywords:
  C:
  - puzzle
  - 'logic'
  de:
  - Rätsel
Url:
  homepage: https://apps.kde.org/picmi
Icon:
  cached:
  - name: picmi_picmi.png
    width: 64
    height: 64
  remote:
  - url: org/kde/picmi/icons/64x64/picmi_picmi.png
    width: 64
    height: 64
  - url: org/kde/picmi/icons/128x128/picmi_picmi.png
    width: 128
    height: 128
  stock: picmi
Screenshots:
- default: true
  thumbnails:
  - url: org/kde/picmi/image-1_624x527@1.png
    width: 624
  - url: org/kde/picmi/image-1_224x189@1.png
    width: 224
  source-image:
    url: org/kde/picmi/image-1_orig.png
    width: 740
Releases:
- version: 2.0.25123
  type: stable
---
Type: desktop-application
ID: hivelytracker.desktop
Package: hivelytracker
Name:
  C: Hively Tracker
Summary:
  C: 'Tracker program for AHX/HVL'
Icon:
  cached:
  - name: hivelytracker_hivelytracker.png
    width: 64
    height: 64
  stock: hivelytracker
---
Type: addon
ID: x.addon
Package: x
Name:
  C: Not an app
";

    #[test]
    fn ubuntu_apps_are_read_with_their_untranslated_words() {
        let mut found = Vec::new();
        read(PICMI.as_bytes(), |e| found.push(e));
        assert_eq!(found.len(), 2, "the add-on is left out");
        let picmi = &found[0];
        assert_eq!(picmi.id, "org.kde.picmi");
        assert_eq!(picmi.deb, "picmi");
        assert_eq!(picmi.name, "Picmi");
        assert_eq!(picmi.summary, "Puzzle game based on number logic");
        assert_eq!(
            picmi.description,
            [
                "The goal is to reveal the hidden pattern in the board & more.",
                "• One player"
            ]
        );
        assert_eq!(picmi.developer, "KDE");
        assert_eq!(picmi.categories, ["Game", "LogicGame"]);
        assert_eq!(picmi.keywords, ["puzzle", "logic"]);
        assert_eq!(picmi.homepage, "https://apps.kde.org/picmi");
        assert_eq!(
            picmi.icon,
            "https://appstream.ubuntu.com/media/resolute/org/kde/picmi/icons/128x128/picmi_picmi.png"
        );
        assert_eq!(
            picmi.screenshots,
            [(
                "https://appstream.ubuntu.com/media/resolute/org/kde/picmi/image-1_624x527@1.png"
                    .to_string(),
                "https://appstream.ubuntu.com/media/resolute/org/kde/picmi/image-1_orig.png"
                    .to_string()
            )]
        );
        assert_eq!(picmi.version, "2.0.25123");

        let hively = &found[1];
        assert_eq!(hively.id, "hivelytracker");
        assert_eq!(hively.summary, "Tracker program for AHX/HVL");
        assert_eq!(hively.icon, "cached:hivelytracker_hivelytracker.png");
    }
}
