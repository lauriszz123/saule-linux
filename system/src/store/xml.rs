//! Enough of XML to read an AppStream component: elements, their
//! attributes and text, and the five named entities and numbered ones.
//! Comments, `<?…?>` and doctypes are passed over. Not a validating
//! reader: what is malformed is read as well as it can be.

#[derive(Debug, Default, PartialEq)]
pub struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Node>,
    /// The text directly inside, entities replaced, as written.
    pub text: String,
}

impl Node {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// The children named `name`.
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// The first child named `name` with no `xml:lang`: the untranslated one.
    pub fn plain<'a>(&'a self, name: &'a str) -> Option<&'a Node> {
        self.all(name).find(|c| c.attr("xml:lang").is_none())
    }

    /// The text of [`Node::plain`], trimmed and with its runs of white
    /// space made one space.
    pub fn plain_text(&self, name: &str) -> String {
        self.plain(name)
            .map(|n| squeeze(&n.text))
            .unwrap_or_default()
    }
}

/// Runs of white space made one space, and none at the ends.
pub fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first element in `text`, with all inside it.
pub fn parse(text: &str) -> Option<Node> {
    let mut stack: Vec<Node> = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        if let Some(top) = stack.last_mut() {
            top.text.push_str(&unescape(&rest[..open]));
        }
        rest = &rest[open..];
        if let Some(after) = rest.strip_prefix("<!--") {
            rest = after.find("-->").map_or("", |end| &after[end + 3..]);
            continue;
        }
        if rest.starts_with("<?") || rest.starts_with("<!") {
            rest = rest.find('>').map_or("", |end| &rest[end + 1..]);
            continue;
        }
        let end = rest.find('>')?;
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            let node = stack.pop()?;
            debug_assert_eq!(node.name, name.trim());
            match stack.last_mut() {
                Some(parent) => parent.children.push(node),
                None => return Some(node),
            }
            continue;
        }
        let closed = tag.ends_with('/');
        let node = element(tag.trim_end_matches('/'));
        if closed {
            match stack.last_mut() {
                Some(parent) => parent.children.push(node),
                None => return Some(node),
            }
        } else {
            stack.push(node);
        }
    }
    None
}

/// An opening tag's name and attributes (`image type="source" width="1"`).
fn element(tag: &str) -> Node {
    let tag = tag.trim();
    let (name, mut rest) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
    let mut attrs = Vec::new();
    while let Some(eq) = rest.find('=') {
        let key = rest[..eq].trim().to_string();
        let after = rest[eq + 1..].trim_start();
        let Some(quote) = after.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            break;
        };
        let value_end = after[1..].find(quote).map_or(after.len(), |i| i + 1);
        attrs.push((key, unescape(&after[1..value_end])));
        rest = after.get(value_end + 1..).unwrap_or("");
    }
    Node {
        name: name.to_string(),
        attrs,
        ..Node::default()
    }
}

/// `&amp;` and the other named entities, and `&#38;` / `&#x26;`.
pub fn unescape(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';').filter(|end| *end < 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let name = &rest[1..end];
        let named = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => name
                .strip_prefix("#x")
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| name.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                .and_then(char::from_u32),
        };
        match named {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elements_attributes_and_text_are_read() {
        let text = r#"<component type="desktop-application">
            <!-- a note -->
            <id>org.gimp.GIMP</id>
            <name>GNU Image &amp; Manipulation</name>
            <name xml:lang="de">GIMP</name>
            <icon height="128" type="remote" width="128">https://x/y.png</icon>
            <launchable type="desktop-id"/>
            <summary>&#8220;Paint&#x201D;</summary>
          </component>"#;
        let node = parse(text).unwrap();
        assert_eq!(node.name, "component");
        assert_eq!(node.attr("type"), Some("desktop-application"));
        assert_eq!(node.plain_text("id"), "org.gimp.GIMP");
        assert_eq!(node.plain_text("name"), "GNU Image & Manipulation");
        assert_eq!(node.all("name").count(), 2);
        assert_eq!(node.plain("icon").unwrap().attr("width"), Some("128"));
        assert_eq!(node.plain_text("summary"), "\u{201c}Paint\u{201d}");
        assert!(node.plain("launchable").is_some());
    }

    #[test]
    fn a_broken_entity_is_left_as_written() {
        assert_eq!(unescape("A & B &bogus; &amp"), "A & B &bogus; &amp");
    }
}
