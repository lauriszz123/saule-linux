//! Flathub's catalog: its AppStream file (every app on it, with its icon,
//! screenshots, Flatpak reference and whether Flathub verified its maker),
//! read a component at a time as it is unpacked; and its lists of apps by
//! popularity, trend and age, from its API.

use std::io::BufRead;

use super::entry::Entry;
use super::xml::{self, Node};

pub const APPSTREAM: &str = "https://dl.flathub.org/repo/appstream/x86_64/appstream.xml.gz";
/// Where the icons an entry has by name only (`type="cached"`) are.
const ICONS: &str = "https://dl.flathub.org/repo/appstream/x86_64/icons/128x128";
pub const API: &str = "https://flathub.org/api/v2";

/// Each desktop application in an AppStream file, as it is read. A
/// component may end and the next begin on one line.
pub fn read(from: impl BufRead, mut each: impl FnMut(Entry)) {
    const END: &str = "</component>";
    let mut buffer = String::new();
    let mut inside = false;
    for line in from.lines().map_while(Result::ok) {
        buffer.push_str(&line);
        buffer.push('\n');
        loop {
            if !inside {
                match buffer
                    .find("<component ")
                    .or_else(|| buffer.find("<component>"))
                {
                    Some(at) => {
                        buffer.drain(..at);
                        inside = true;
                    }
                    None => {
                        buffer.clear();
                        break;
                    }
                }
            }
            match buffer.find(END) {
                Some(at) => {
                    let component: String = buffer.drain(..at + END.len()).collect();
                    inside = false;
                    take(&component, &mut each);
                }
                None => break,
            }
        }
    }
}

fn take(text: &str, each: &mut impl FnMut(Entry)) {
    if let Some(entry) = xml::parse(text).as_ref().and_then(entry) {
        each(entry);
    }
}

/// A component's entry: only a desktop application with a Flatpak
/// reference.
pub fn entry(node: &Node) -> Option<Entry> {
    // "desktop" is what it was called before: Firefox's is.
    if !matches!(node.attr("type"), Some("desktop-application" | "desktop")) {
        return None;
    }
    let flatpak = node
        .all("bundle")
        .find(|b| b.attr("type") == Some("flatpak"))
        .map(|b| xml::squeeze(&b.text))?;
    let id = node.plain_text("id");
    if id.is_empty() {
        return None;
    }
    let list = |outer: &str, inner: &str| -> Vec<String> {
        node.plain(outer)
            .map(|o| {
                o.all(inner)
                    .map(|c| xml::squeeze(&c.text))
                    .filter(|t| !t.is_empty())
                    .collect()
            })
            .unwrap_or_default()
    };
    let developer = node
        .plain("developer")
        .map(|d| d.plain_text("name"))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| node.plain_text("developer_name"));
    Some(Entry {
        id: id.trim_end_matches(".desktop").to_string(),
        name: node.plain_text("name"),
        summary: node.plain_text("summary"),
        description: node
            .plain("description")
            .map(paragraphs)
            .unwrap_or_default(),
        categories: list("categories", "category"),
        keywords: list("keywords", "keyword"),
        developer,
        icon: icon(node),
        screenshots: screenshots(node),
        license: node.plain_text("project_license"),
        homepage: node
            .all("url")
            .find(|u| u.attr("type") == Some("homepage"))
            .map(|u| xml::squeeze(&u.text))
            .unwrap_or_default(),
        version: node
            .plain("releases")
            .and_then(|r| r.all("release").next())
            .and_then(|r| r.attr("version"))
            .unwrap_or_default()
            .to_string(),
        flatpak,
        deb: String::new(),
        verified: node.plain("custom").is_some_and(|c| {
            c.all("value").any(|v| {
                v.attr("key") == Some("flathub::verification::verified") && v.text.trim() == "true"
            })
        }),
        also: list("provides", "id"),
    })
}

/// A description's paragraphs and list items, in order.
fn paragraphs(description: &Node) -> Vec<String> {
    let mut out = Vec::new();
    for child in &description.children {
        match child.name.as_str() {
            "p" => out.push(xml::squeeze(&child.text)),
            "ul" | "ol" => {
                for item in child.all("li").filter(|li| li.attr("xml:lang").is_none()) {
                    out.push(format!("• {}", xml::squeeze(&item.text)));
                }
            }
            _ => {}
        }
    }
    out.retain(|p| !p.is_empty() && p != "• ");
    out
}

/// The largest remote icon of scale 1, up to 128 pixels: an address.
fn icon(node: &Node) -> String {
    let side = |i: &Node| i.attr("width").and_then(|w| w.parse::<u32>().ok()).unwrap_or(0);
    let plain = |i: &&Node| i.attr("scale").is_none_or(|s| s == "1");
    node.all("icon")
        .filter(|i| i.attr("type") == Some("remote") && plain(i))
        .max_by_key(|i| side(i))
        .map(|i| xml::squeeze(&i.text))
        .or_else(|| {
            let kept = node.all("icon").find(|i| i.attr("type") == Some("cached") && plain(i) && side(i) == 128)?;
            Some(format!("{ICONS}/{}", xml::squeeze(&kept.text)))
        })
        .unwrap_or_default()
}

/// Each screenshot's thumbnail nearest 752 pixels wide and the one nearest
/// 1248 (for a sharper screen), the default first.
fn screenshots(node: &Node) -> Vec<(String, String)> {
    let Some(all) = node.plain("screenshots") else {
        return Vec::new();
    };
    let mut shots: Vec<(bool, (String, String))> = all
        .all("screenshot")
        .filter_map(|shot| {
            let images: Vec<(u32, String)> = shot
                .all("image")
                .map(|i| {
                    (
                        i.attr("width").and_then(|w| w.parse().ok()).unwrap_or(0),
                        xml::squeeze(&i.text),
                    )
                })
                .filter(|(_, url)| !url.is_empty())
                .collect();
            let nearest = |want: u32| {
                images
                    .iter()
                    .min_by_key(|(w, _)| w.abs_diff(want))
                    .map(|(_, url)| url.clone())
            };
            Some((
                shot.attr("type") == Some("default"),
                (nearest(752)?, nearest(1248)?),
            ))
        })
        .collect();
    shots.sort_by_key(|(default, _)| !*default);
    shots.into_iter().map(|(_, s)| s).take(8).collect()
}

/// The app ids of a page of one of Flathub's collections
/// (`/collection/popular`), each with its installs last month.
pub fn collection(json: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut rest = json;
    while let Some(at) = rest.find("\"app_id\":\"") {
        rest = &rest[at + 10..];
        let Some(end) = rest.find('"') else { break };
        let id = rest[..end].to_string();
        let installs = rest
            .find("\"installs_last_month\":")
            .filter(|at| !rest[..*at].contains("\"app_id\":\""))
            .and_then(|at| {
                let digits: String = rest[at + 22..]
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
                digits.parse().ok()
            })
            .unwrap_or(0);
        out.push((id, installs));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIMP: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<components version="0.8" origin="flatpak">
  <component type="desktop-application">
    <id>org.gimp.GIMP</id>
    <name>GNU Image Manipulation Program</name>
    <name xml:lang="de">GIMP</name>
    <summary>High-end image creation and manipulation</summary>
    <project_license>GPL-3.0+ AND LGPL-3.0+</project_license>
    <description xml:lang="bg"><p>Не</p></description>
    <description>
      <p>GIMP is an acronym for GNU Image
      Manipulation Program.</p>
      <ul><li>Paint</li><li xml:lang="de">Malen</li><li>Retouch</li></ul>
    </description>
    <developer><name>The GIMP team</name></developer>
    <icon height="64" type="cached" width="64">org.gimp.GIMP.png</icon>
    <icon height="128" type="remote" width="128">https://dl.flathub.org/icons/128x128/org.gimp.GIMP.png</icon>
    <icon height="128" scale="2" type="remote" width="128">https://dl.flathub.org/icons/128x128@2/org.gimp.GIMP.png</icon>
    <url type="homepage">https://www.gimp.org/</url>
    <categories><category>Graphics</category><category>2DGraphics</category></categories>
    <provides><id>gimp.desktop</id></provides>
    <screenshots>
      <screenshot>
        <image height="1080" type="source" width="1920">https://x/2_orig.png</image>
        <image type="thumbnail" width="752">https://x/2_752.png</image>
        <image type="thumbnail" width="1248">https://x/2_1248.png</image>
      </screenshot>
      <screenshot type="default">
        <image type="thumbnail" width="624">https://x/1_624.png</image>
        <image type="thumbnail" width="1248">https://x/1_1248.png</image>
      </screenshot>
    </screenshots>
    <releases><release version="3.2.1" timestamp="1"/><release version="3.2.0"/></releases>
    <bundle type="flatpak" runtime="org.gnome.Platform/x86_64/51">app/org.gimp.GIMP/x86_64/stable</bundle>
    <custom><value key="flathub::verification::verified">true</value></custom>
  </component><component type="runtime"><id>org.gnome.Platform</id><bundle type="flatpak">runtime/x</bundle></component>
  <component type="desktop-application"><id>no.Bundle</id><name>None</name></component>
</components>
"#;

    #[test]
    fn an_app_described_the_older_way_is_an_app_too() {
        let text = r#"<components><component type="desktop"><id>org.mozilla.firefox</id><name>Firefox</name>
            <icon height="64" type="cached" width="64">org.mozilla.firefox.png</icon>
            <icon height="128" type="cached" width="128">org.mozilla.firefox.png</icon>
            <bundle type="flatpak">app/org.mozilla.firefox/x86_64/stable</bundle></component>
            <component type="addon"><id>x</id><name>X</name><bundle type="flatpak">runtime/x/x86_64/stable</bundle></component></components>"#;
        let mut found = Vec::new();
        read(text.as_bytes(), |e| found.push(e));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Firefox");
        assert_eq!(found[0].icon, "https://dl.flathub.org/repo/appstream/x86_64/icons/128x128/org.mozilla.firefox.png");
    }

    #[test]
    fn a_flathub_app_is_read_with_its_untranslated_words() {
        let mut found = Vec::new();
        read(GIMP.as_bytes(), |e| found.push(e));
        assert_eq!(
            found.len(),
            1,
            "the runtime and the app without a bundle are left out"
        );
        let gimp = &found[0];
        assert_eq!(gimp.id, "org.gimp.GIMP");
        assert_eq!(gimp.name, "GNU Image Manipulation Program");
        assert_eq!(
            gimp.description,
            [
                "GIMP is an acronym for GNU Image Manipulation Program.",
                "• Paint",
                "• Retouch"
            ]
        );
        assert_eq!(gimp.developer, "The GIMP team");
        assert_eq!(
            gimp.icon,
            "https://dl.flathub.org/icons/128x128/org.gimp.GIMP.png"
        );
        assert_eq!(gimp.categories, ["Graphics", "2DGraphics"]);
        assert_eq!(gimp.also, ["gimp.desktop"]);
        assert_eq!(gimp.version, "3.2.1");
        assert_eq!(gimp.flatpak, "app/org.gimp.GIMP/x86_64/stable");
        assert!(gimp.verified);
        assert_eq!(
            gimp.screenshots,
            [
                (
                    "https://x/1_624.png".to_string(),
                    "https://x/1_1248.png".to_string()
                ),
                (
                    "https://x/2_752.png".to_string(),
                    "https://x/2_1248.png".to_string()
                ),
            ]
        );
    }

    #[test]
    fn a_collection_page_gives_ids_and_installs() {
        let json = r#"{"hits":[{"name":"Firefox","app_id":"org.mozilla.firefox","installs_last_month":203580},{"app_id":"x.Y","name":"Y"},{"app_id":"a.B","installs_last_month":7}],"totalHits":3}"#;
        assert_eq!(
            collection(json),
            [
                ("org.mozilla.firefox".to_string(), 203580),
                ("x.Y".to_string(), 0),
                ("a.B".to_string(), 7)
            ]
        );
    }
}
