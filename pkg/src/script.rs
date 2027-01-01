//! What a package's install script (`postinst`) says it puts in place,
//! read rather than run: the links it makes with `update-alternatives`, and
//! to its commands with `ln`, the settings files it copies with `ucf`, and
//! the icons it hands to `xdg-icon-resource` (Chrome's). Scripts write these with
//! variables and loops (Wine's makes `wine`, `winecfg` and twenty more from
//! one list), so assignments, `for` loops and quotes are followed. All of
//! a script's branches are read, as if each were taken; a word with
//! something not known here in it (`$(…)`) keeps its `$`, and whatever has
//! such a word is left out.

use std::collections::HashMap;

/// What a script puts in place.
#[derive(Debug, Default, PartialEq)]
pub struct Said {
    /// `update-alternatives --install`'s links, and their `--slave`s:
    /// the link and what it is to point at.
    pub links: Vec<(String, String)>,
    /// `ucf`'s files: the one the package has, and where it goes.
    pub settings: Vec<(String, String)>,
    /// `xdg-icon-resource install`'s pictures, and what the icon each is of
    /// is called.
    pub icons: Vec<(String, String)>,
    /// Files of the package's own that `cp` puts where the desktop looks for
    /// kinds of files, apps and icons (Claude's `.mcpb`): from and to.
    pub copies: Vec<(String, String)>,
}

/// Where what `cp` puts there is taken; elsewhere is Ubuntu's own to say.
const COPIED_TO: [&str; 4] = ["/usr/share/mime/packages/", "/usr/share/applications/", "/usr/share/icons/", "/usr/share/pixmaps/"];

pub fn read(script: &str) -> Said {
    let commands = commands(script);
    let mut reader = Reader {
        commands: &commands,
        variables: HashMap::from([
            ("1".to_string(), "configure".to_string()),
            ("DPKG_ROOT".to_string(), String::new()),
        ]),
        said: Said::default(),
        steps: 0,
    };
    reader.run(0, commands.len());
    reader.said
}

/// More than any real script takes, loops counted: an end for one that is
/// written so as to have none.
const MOST_STEPS: usize = 20_000;

/// Words after which another command starts at once.
const BEFORE_A_COMMAND: [&str; 9] = ["then", "do", "else", "if", "elif", "while", "until", "!", "{"];

/// The commands of a script, each its words as they are written, quotes
/// and all.
fn commands(script: &str) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    let mut now: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut chars = script.chars().peekable();
    // The word being read ends; a word that only leads to a command is
    // one by itself.
    fn end_word(word: &mut String, now: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
        if word.is_empty() {
            return;
        }
        now.push(std::mem::take(word));
        if now.len() == 1 && BEFORE_A_COMMAND.contains(&now[0].as_str()) {
            out.push(std::mem::take(now));
        }
    }
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('\n') | None => {}
                Some(next) => {
                    word.push('\\');
                    word.push(next);
                }
            },
            '\'' => {
                word.push(c);
                for next in chars.by_ref() {
                    word.push(next);
                    if next == '\'' {
                        break;
                    }
                }
            }
            '"' => {
                word.push(c);
                while let Some(next) = chars.next() {
                    if next == '\\' {
                        match chars.next() {
                            Some('\n') | None => {}
                            Some(escaped) => word.extend(['\\', escaped]),
                        }
                        continue;
                    }
                    word.push(next);
                    if next == '"' {
                        break;
                    }
                }
            }
            '`' => {
                // Another program's output: not known here, as `$(…)`.
                word.push_str("$(");
                for next in chars.by_ref() {
                    if next == '`' {
                        break;
                    }
                }
                word.push(')');
            }
            '$' if matches!(chars.peek(), Some('(' | '{')) => {
                let (open, close) = if chars.peek() == Some(&'(') { ('(', ')') } else { ('{', '}') };
                word.push(c);
                let mut deep = 0;
                for next in chars.by_ref() {
                    word.push(next);
                    if next == open {
                        deep += 1;
                    } else if next == close {
                        deep -= 1;
                        if deep == 0 {
                            break;
                        }
                    }
                }
            }
            '#' if word.is_empty() => {
                while chars.peek().is_some_and(|next| *next != '\n') {
                    chars.next();
                }
            }
            ' ' | '\t' => end_word(&mut word, &mut now, &mut out),
            '\n' | ';' | '&' | '|' | '(' | ')' => {
                end_word(&mut word, &mut now, &mut out);
                if !now.is_empty() {
                    out.push(std::mem::take(&mut now));
                }
            }
            _ => word.push(c),
        }
    }
    end_word(&mut word, &mut now, &mut out);
    if !now.is_empty() {
        out.push(now);
    }
    out
}

struct Reader<'a> {
    commands: &'a [Vec<String>],
    variables: HashMap<String, String>,
    said: Said,
    steps: usize,
}

impl Reader<'_> {
    fn run(&mut self, from: usize, to: usize) {
        let mut at = from;
        while at < to {
            self.steps += 1;
            if self.steps > MOST_STEPS {
                return;
            }
            let command = &self.commands[at];
            let looped = command[0] == "for" && command.len() > 3 && command[2] == "in";
            if let Some(done) = looped.then(|| self.done(at, to)).flatten() {
                let values: Vec<String> = command[3..].iter().flat_map(|word| self.words(word)).collect();
                for value in values {
                    self.variables.insert(command[1].clone(), value);
                    self.run(at + 1, done);
                }
                at = done + 1;
                continue;
            }
            self.act(command);
            at += 1;
        }
    }

    /// Where the loop that starts at `at` ends.
    fn done(&self, at: usize, to: usize) -> Option<usize> {
        let mut deep = 0;
        (at..to).find(|i| {
            match self.commands[*i][0].as_str() {
                "for" | "while" | "until" => deep += 1,
                "done" => deep -= 1,
                _ => {}
            }
            deep == 0
        })
    }

    fn act(&mut self, command: &[String]) {
        let assigned = command.iter().take_while(|word| assignment(word).is_some()).count();
        if assigned == command.len() {
            for (name, value) in command.iter().filter_map(|word| assignment(word)) {
                let value = self.joined(value);
                self.variables.insert(name.to_string(), value);
            }
            return;
        }
        let words: Vec<String> = command[assigned..].iter().flat_map(|word| self.words(word)).collect();
        let Some((program, words)) = words.split_first() else {
            return;
        };
        match program.rsplit('/').next() {
            Some("update-alternatives") => self.alternatives(words),
            Some("ucf") => {
                let paths: Vec<&String> = words.iter().filter(|word| !word.starts_with('-')).collect();
                if let [from, to] = paths[..] {
                    if known(from) && known(to) {
                        self.said.settings.push((from.clone(), to.clone()));
                    }
                }
            }
            // A command's link (`ln -sf /opt/Signal/signal-desktop
            // /usr/bin/signal-desktop`). Others are left out: what they are
            // for is Ubuntu's own to say.
            Some("ln") if words.iter().any(|word| word.starts_with('-') && !word.starts_with("--") && word.contains('s')) => {
                let paths: Vec<&String> = words.iter().filter(|word| !word.starts_with('-')).collect();
                if let [path, link] = paths[..] {
                    let path = &from_link(path, link);
                    if known(path) && known(link) && ["/usr/bin/", "/usr/games/"].iter().any(|folder| link.starts_with(folder)) {
                        self.said.links.push((link.clone(), path.clone()));
                    }
                }
            }
            Some("cp") => {
                let paths: Vec<&String> = words.iter().filter(|word| !word.starts_with('-')).collect();
                if let [from, to] = paths[..] {
                    if known(from) && known(to) && !to.ends_with('/') && COPIED_TO.iter().any(|folder| to.starts_with(folder)) {
                        self.said.copies.push((from.clone(), to.clone()));
                    }
                }
            }
            // `xdg-desktop-menu install`: the app's entry (Spotify's).
            Some(_) if (program.ends_with("xdg-desktop-menu") || program.contains("command -v xdg-desktop-menu")) && words.first().is_some_and(|word| word == "install") => {
                for from in words.iter().filter(|word| known(word) && word.ends_with(".desktop")) {
                    let name = from.rsplit('/').next().unwrap_or_default();
                    self.said.copies.push((from.clone(), format!("/usr/share/applications/{name}")));
                }
            }
            // By whatever the script found it as (`$(command -v …)`).
            Some(_) if (program.ends_with("xdg-icon-resource") || program.starts_with(['$', '`'])) && words.first().is_some_and(|word| word == "install") => {
                if let [.., file, name] = words {
                    let plain = !name.is_empty() && !name.starts_with(['-', '.']) && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
                    // One of a loop over `icons/x-*.png` as well.
                    let several = file.matches('*').count() == 1 && file.rsplit('/').next().is_some_and(|name| name.contains('*'));
                    if (known(file) || several && known(&file.replace('*', ""))) && file.ends_with(".png") && plain {
                        self.said.icons.push((file.clone(), name.clone()));
                    }
                }
            }
            _ => {}
        }
    }

    /// `--install LINK NAME PATH PRIORITY [--slave LINK NAME PATH]…`
    fn alternatives(&mut self, words: &[String]) {
        let mut i = 0;
        while i + 3 < words.len() {
            let long = match words[i].as_str() {
                "--install" => 5,
                "--slave" => 4,
                _ => {
                    i += 1;
                    continue;
                }
            };
            let (link, path) = (&words[i + 1], &words[i + 3]);
            if known(link) && known(path) {
                self.said.links.push((link.clone(), path.clone()));
            }
            i += long;
        }
    }

    /// A written word as the shell gives it to a program: none, one, or as
    /// many as an unquoted variable has.
    fn words(&self, written: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut now = String::new();
        let mut there = false;
        self.expand(written, &mut |piece, quoted| {
            if quoted {
                now.push_str(piece);
                there = true;
                return;
            }
            for (i, part) in piece.split(char::is_whitespace).enumerate() {
                if i > 0 && there {
                    out.push(std::mem::take(&mut now));
                    there = false;
                }
                if !part.is_empty() {
                    now.push_str(part);
                    there = true;
                }
            }
        });
        if there {
            out.push(now);
        }
        out
    }

    /// A written word as one, as an assignment takes it.
    fn joined(&self, written: &str) -> String {
        let mut out = String::new();
        self.expand(written, &mut |piece, _| out.push_str(piece));
        out
    }

    /// The pieces of a written word, its variables' values among them, and
    /// whether each is kept whole (quoted, or not a variable's).
    fn expand(&self, written: &str, piece: &mut dyn FnMut(&str, bool)) {
        let mut chars = written.chars().peekable();
        let mut double = false;
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(next) = chars.next() {
                        piece(next.encode_utf8(&mut [0; 4]), true);
                    }
                }
                '"' => {
                    double = !double;
                    piece("", true);
                }
                '\'' if !double => {
                    let text: String = chars.by_ref().take_while(|next| *next != '\'').collect();
                    piece(&text, true);
                }
                '$' => {
                    let mut name = String::new();
                    let braced = chars.peek() == Some(&'{');
                    if braced {
                        chars.next();
                        name.extend(chars.by_ref().take_while(|next| *next != '}'));
                    } else {
                        while let Some(next) = chars.next_if(|next| next.is_ascii_alphanumeric() || *next == '_') {
                            name.push(next);
                            // `$1` is one digit.
                            if name.len() == 1 && next.is_ascii_digit() {
                                break;
                            }
                        }
                    }
                    // `${NAME:-what else}`.
                    let (short, other) = name.split_once(":-").map_or((name.as_str(), None), |(name, other)| (name, Some(other)));
                    match self.variables.get(short).map(String::as_str).or(other.filter(|other| !other.contains('$'))) {
                        Some(value) => piece(value, double),
                        None => piece(&format!("${name}"), true),
                    }
                }
                _ => piece(c.encode_utf8(&mut [0; 4]), true),
            }
        }
    }
}

/// What a link at `link` to `path` points at, from the top: `../lib/x` is
/// from the link's own folder.
fn from_link(path: &str, link: &str) -> String {
    if path.starts_with(['/', '$']) {
        return path.to_string();
    }
    let mut parts: Vec<&str> = link.split('/').filter(|part| !part.is_empty()).collect();
    parts.pop();
    for part in path.split('/') {
        match part {
            ".." => {
                parts.pop();
            }
            "" | "." => {}
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// A path with nothing in it that is not known here.
fn known(path: &str) -> bool {
    path.starts_with('/') && !path.contains(['$', '*', '?'])
}

/// `NAME=VALUE`, its value as it is written.
fn assignment(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (plain && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')).then_some((name, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(script: &str) -> Vec<(String, String)> {
        read(script).links
    }

    fn pair(link: &str, path: &str) -> (String, String) {
        (link.to_string(), path.to_string())
    }

    #[test]
    fn a_command_s_link_and_an_app_s_icons_are_read() {
        let script = "ln -sf '/opt/Signal/signal-desktop' '/usr/bin/signal-desktop'\nln -s ../lib/x /usr/bin/y\nln -snf /usr/lib/a /opt/b\nln /a /usr/bin/c\n";
        assert_eq!(links(script), [pair("/usr/bin/signal-desktop", "/opt/Signal/signal-desktop"), pair("/usr/bin/y", "/usr/lib/x")]);
        let chrome = "XDG_ICON_RESOURCE=\"`command -v xdg-icon-resource 2> /dev/null || true`\"\nfor icon in product_logo_16.png  product_logo_256.png; do\n  size=\"$(echo ${icon} | sed 's/[^0-9]//g')\"\n  \"$XDG_ICON_RESOURCE\" install --size \"${size}\" \"/opt/google/chrome/${icon}\" \\\n    \"google-chrome\"\ndone\n";
        assert_eq!(
            read(chrome).icons,
            [pair("/opt/google/chrome/product_logo_16.png", "google-chrome"), pair("/opt/google/chrome/product_logo_256.png", "google-chrome")]
        );
    }

    #[test]
    fn an_app_s_entry_and_icons_handed_to_xdg_utils_are_read() {
        let script = concat!(
            "at=$PWD\nif [ -e /usr/share/x ]; then\n  at=/usr/share/x\nfi\n",
            "ICONS=\"$(command -v xdg-icon-resource 2>/dev/null)\"\n",
            "for icon in \"$at\"/icons/x-*.png; do\n  size=\"${icon##*/x-}\"\n",
            "  \"$ICONS\" install --noupdate --size \"${size%.png}\" \"$icon\" \"x-client\"\ndone\n",
            "MENU=\"$(command -v xdg-desktop-menu 2>/dev/null)\"\n\"$MENU\" install --novendor \"$at/x.desktop\"\n",
        );
        let said = read(script);
        assert_eq!(said.icons, [pair("/usr/share/x/icons/x-*.png", "x-client")]);
        assert_eq!(said.copies, [pair("/usr/share/x/x.desktop", "/usr/share/applications/x.desktop")]);
    }

    #[test]
    fn a_kind_of_file_a_script_copies_is_read() {
        let script = "ROOT=\"${DPKG_ROOT:-}\"\nSRC=\"$ROOT/usr/lib/claude/x.xml\"\nAT=\"$ROOT/usr/share/mime/packages/x.xml\"\nf() {\n  rm -f \"$AT\"  # see\n  cp \"$SRC\" \"$AT\"\n}\ncp -f a b\ncp /opt/x /etc/apparmor.d/x\n";
        assert_eq!(read(script).copies, [pair("/usr/lib/claude/x.xml", "/usr/share/mime/packages/x.xml")]);
    }

    #[test]
    fn alternatives_are_read_from_a_script() {
        let script = "#!/bin/sh\nset -e\nupdate-alternatives --install /usr/bin/cc cc /usr/bin/gcc 20 \\\n  --slave /usr/share/man/man1/cc.1.gz cc.1.gz /usr/share/man/man1/gcc.1.gz\nupdate-alternatives --install \"$X\" y z 1\n";
        assert_eq!(
            links(script),
            [
                pair("/usr/bin/cc", "/usr/bin/gcc"),
                pair("/usr/share/man/man1/cc.1.gz", "/usr/share/man/man1/gcc.1.gz"),
            ]
        );
    }

    /// ImageMagick's: a loop, and a variable in the middle of a word.
    #[test]
    fn alternatives_made_in_a_loop_are_read() {
        let script = "if [ \"$1\" = \"configure\" ]\nthen\n    # each program's\n    for prog in compare convert; do\n\tif dpkg --compare-versions \"$2\" lt-nl \"8:6\"; then\n\t    if  update-alternatives --list $prog > /dev/null 2>&1; then\n\t\tupdate-alternatives --remove-all $prog\n\t    fi\n\tfi\n\tupdate-alternatives --install /usr/bin/$prog \\\n\t    $prog /usr/bin/$prog-im7.q16 10000\n    done\nfi\nupdate-alternatives --install /usr/bin/x x /usr/bin/y 1\n";
        assert_eq!(
            links(script),
            [
                pair("/usr/bin/compare", "/usr/bin/compare-im7.q16"),
                pair("/usr/bin/convert", "/usr/bin/convert-im7.q16"),
                pair("/usr/bin/x", "/usr/bin/y"),
            ]
        );
    }

    /// Wine's: a list over several lines, and arguments gathered in a
    /// variable that is given as words.
    #[test]
    fn alternatives_gathered_in_a_variable_are_read() {
        let script = "    apps=\"\n          wine\n          winecfg\n\n          wine64\"\n    slaves=\"\"\n    for app in $apps; do\n        slaves=\"$slaves\n                --slave /usr/bin/$app $app\n                        /usr/bin/${app}-stable\"\n    done\n    update-alternatives --quiet \\\n        --install /usr/share/wine/collection wine.collection \\\n                /usr/share/wine/collection-stable 70 \\\n        $slaves \\\n\nfi\n";
        assert_eq!(
            links(script),
            [
                pair("/usr/share/wine/collection", "/usr/share/wine/collection-stable"),
                pair("/usr/bin/wine", "/usr/bin/wine-stable"),
                pair("/usr/bin/winecfg", "/usr/bin/winecfg-stable"),
                pair("/usr/bin/wine64", "/usr/bin/wine64-stable"),
            ]
        );
    }

    /// xz's: what a function prints is not known, the link itself is.
    #[test]
    fn what_another_program_prints_is_left_out() {
        let script = "slave () {\n\techo \"--slave $1/$2 $2 $1/$3\"\n}\nupdate-alternatives --install /usr/bin/lzma lzma /usr/bin/xz 20 $(\n\tslave /usr/bin unlzma unxz\n\tfor util in cat more\n\tdo\n\t\tslave /usr/bin lz$util xz$util\n\tdone\n)\nupdate-alternatives --install /usr/bin/`uname` a /usr/bin/b 1\n";
        assert_eq!(links(script), [pair("/usr/bin/lzma", "/usr/bin/xz")]);
    }

    /// LibreOffice's.
    #[test]
    fn settings_files_copied_with_ucf_are_read() {
        let script = "if [ \"$1\" = \"configure\" ] || [ \"$1\" = \"abort-upgrade\" ]; then\n\tucf --three-way \"/usr/lib/libreoffice/share/.registry/main.xcd\" \"/etc/libreoffice/registry/main.xcd\"\n\tucfr --force libreoffice-common \"/etc/libreoffice/registry/main.xcd\"\nfi\nF=/usr/share/x/x.conf; ucf --debconf-ok $F /etc/x.conf\nucf \"$TMP\" /etc/y.conf\n";
        assert_eq!(
            read(script).settings,
            [
                pair("/usr/lib/libreoffice/share/.registry/main.xcd", "/etc/libreoffice/registry/main.xcd"),
                pair("/usr/share/x/x.conf", "/etc/x.conf"),
            ]
        );
    }

    #[test]
    fn a_script_without_an_end_ends() {
        assert_eq!(read("for a in b c\nupdate-alternatives"), Said::default());
        let nested = "for a in 1 2 3 4 5 6 7 8 9; do ".repeat(12) + "x; " + &"done; ".repeat(12);
        assert_eq!(read(&nested), Said::default());
        assert_eq!(read("x=\"unfinished"), Said::default());
    }
}
