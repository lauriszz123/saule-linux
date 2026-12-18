//! Scriptlets of a filter list (uBlock Origin's `example.com##+js(set,
//! adBlock, false)`): small scripts run on a site's pages before the
//! page's own, which take apart what network rules cannot (an ad
//! script's click trap, an ad blocker check, a pop-up opened by script).
//! WebKit's content blockers have no such thing: the scriptlets are kept
//! as a table, a line a site and scriptlet, which Web's process
//! extension (webprocess.c) looks a page's site up in, running its own
//! versions of them (scriptlets.js).
//!
//! A line: `SITE\tNAME\tARG\tARG…`, the name as scriptlets.js has it,
//! the lines in order of their sites;
//! `-SITE\tNAME` (or `-SITE\t` for every one) for a site where it is
//! not run (`~site` in a rule's sites, or `site#@#+js(name)`). A site is
//! a host (and every host under it) or `name.*` (that name under any
//! ending). Scriptlets Web does not have are left out.

/// Each scriptlet Web has: uBlock Origin's names for it, the first the
/// one scriptlets.js has.
const NAMES: [&[&str]; 18] = [
    &["set-constant", "set"],
    &["abort-on-property-read", "aopr"],
    &["abort-on-property-write", "aopw"],
    &["abort-current-script", "acs", "abort-current-inline-script", "acis"],
    &["abort-on-stack-trace", "aost"],
    &["remove-node-text", "rmnt"],
    &["no-window-open-if", "nowoif", "window.open-defuser"],
    &["no-setTimeout-if", "nostif", "prevent-setTimeout", "setTimeout-defuser"],
    &["no-setInterval-if", "nosiif", "prevent-setInterval", "setInterval-defuser"],
    &["addEventListener-defuser", "aeld", "prevent-addEventListener"],
    &["no-fetch-if", "prevent-fetch"],
    &["no-xhr-if", "prevent-xhr"],
    &["nano-setInterval-booster", "nano-sib"],
    &["nano-setTimeout-booster", "nano-stb"],
    &["noeval-if", "prevent-eval-if"],
    &["noeval"],
    &["remove-attr", "ra"],
    &["json-prune"],
];

/// The name scriptlets.js has for `name` (with or without `.js`), or None
/// for one Web does not have.
fn known(name: &str) -> Option<&'static str> {
    let name = name.trim().trim_end_matches(".js");
    NAMES.iter().find(|names| names.contains(&name)).map(|names| names[0])
}

/// The scriptlets of `list` as Web's table, and how many rules they were.
pub fn table(list: &str) -> (String, usize) {
    let mut out = String::new();
    let mut count = 0;
    for line in list.lines() {
        let line = line.trim();
        let (sites, call, exception) = if let Some((sites, call)) = line.split_once("#@#+js(") {
            (sites, call, true)
        } else if let Some((sites, call)) = line.split_once("##+js(") {
            (sites, call, false)
        } else {
            continue;
        };
        let Some(call) = call.strip_suffix(')') else {
            continue;
        };
        let args = arguments(call);
        let name = args.first().map(String::as_str).unwrap_or("");
        // `site#@#+js()`: none run there.
        let name = match (exception, name.is_empty()) {
            (true, true) => "",
            _ => match known(name) {
                Some(name) => name,
                None => continue,
            },
        };
        let mut said = false;
        for site in sites.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let (off, site) = match site.strip_prefix('~') {
                Some(site) => (true, site),
                None => (exception, site),
            };
            if !plain_site(site) {
                continue;
            }
            let site = site.to_ascii_lowercase();
            if off {
                out.push_str(&format!("-{site}\t{name}\n"));
            } else {
                out.push_str(&site);
                out.push('\t');
                out.push_str(name);
                for arg in &args[1..] {
                    out.push('\t');
                    out.push_str(arg);
                }
                out.push('\n');
                said = true;
            }
        }
        // A scriptlet for every site is not run: one on every page, on
        // no list's word but a guess, would break more than it mends.
        if said {
            count += 1;
        }
    }
    (sorted(&out), count)
}

/// The table's lines in order of their sites (an exception's with its
/// site's), each site's in the list's order: the process extension finds
/// a site by halving the file, read where it lies (mapped, so all pages
/// share one copy of it, rather than each holding its own).
fn sorted(table: &str) -> String {
    let mut lines: Vec<&str> = table.lines().collect();
    lines.sort_by_key(|line| line.trim_start_matches('-').split('\t').next().unwrap_or(""));
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

/// A site as a table key can be: letters, digits, `-` and `.`, or `*` for
/// the ending alone (`name.*`).
fn plain_site(site: &str) -> bool {
    let body = site.strip_suffix(".*").unwrap_or(site);
    !body.is_empty() && body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// A scriptlet call's arguments, as uBlock Origin splits them: at commas,
/// but not one after `\`, nor within quotes the argument starts with;
/// each trimmed, and tabs and line ends (which the table's form uses) as
/// spaces.
fn arguments(call: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut rest = call.trim_start();
    loop {
        let mut arg = String::new();
        let quote = rest.chars().next().filter(|c| *c == '\'' || *c == '"' || *c == '`');
        let mut chars = rest.char_indices().peekable();
        if quote.is_some() {
            chars.next();
        }
        let mut end = rest.len();
        let mut closed = false;
        while let Some((at, c)) = chars.next() {
            match c {
                '\\' if matches!(chars.peek(), Some((_, ',')) | Some((_, '\'')) | Some((_, '"')) | Some((_, '`'))) => {
                    let (_, next) = chars.next().unwrap_or((at, c));
                    arg.push(next);
                }
                c if Some(c) == quote && !closed => closed = true,
                ',' if quote.is_none() || closed => {
                    end = at;
                    break;
                }
                c => arg.push(c),
            }
        }
        let arg = if quote.is_some() && closed { arg } else { arg.trim().to_string() };
        args.push(arg.replace(['\t', '\n', '\r'], " "));
        if end >= rest.len() {
            break;
        }
        rest = rest[end + 1..].trim_start();
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_s_scriptlets_are_its_lines() {
        let (table, count) = table("datanodes.to##+js(aeld, click, pop)\nexample.com,shop.example.*##+js(set, adBlock, false)\n");
        assert_eq!(count, 2);
        assert_eq!(
            table,
            "datanodes.to\taddEventListener-defuser\tclick\tpop\n\
             example.com\tset-constant\tadBlock\tfalse\n\
             shop.example.*\tset-constant\tadBlock\tfalse\n"
        );
        // In order of their sites, an exception's with its site's.
        let (table, _) = super::table("b.example##+js(set, x, 1)\na.example,~c.example##+js(nowoif)\nb.example##+js(nostif)\n");
        assert_eq!(
            table,
            "a.example\tno-window-open-if\nb.example\tset-constant\tx\t1\nb.example\tno-setTimeout-if\n-c.example\tno-window-open-if\n"
        );
    }

    #[test]
    fn sites_it_is_not_for_and_exceptions_say_so() {
        let (table, _) = table("example.com,~www.example.com##+js(nowoif)\nexample.org#@#+js(nostif, ads)\nexample.net#@#+js()\n");
        assert_eq!(
            table,
            "example.com\tno-window-open-if\n-example.net\t\n\
             -example.org\tno-setTimeout-if\n-www.example.com\tno-window-open-if\n"
        );
    }

    #[test]
    fn arguments_keep_commas_said_so_and_quotes() {
        assert_eq!(arguments("acs, String.fromCharCode, atob"), ["acs", "String.fromCharCode", "atob"]);
        assert_eq!(arguments(r"rmnt, script, /a\,b|_blank/"), ["rmnt", "script", "/a,b|_blank/"]);
        assert_eq!(arguments("set, x, ' spaced, kept '"), ["set", "x", " spaced, kept "]);
        assert_eq!(arguments("nowoif"), ["nowoif"]);
    }

    #[test]
    fn what_web_does_not_have_or_cannot_key_is_left_out() {
        let (table, count) = table("example.com##+js(trusted-set-cookie, a, b)\n##+js(set, x, 1)\n/re/##+js(set, x, 1)\nexample.com##.ad\n");
        assert_eq!((table.as_str(), count), ("", 0));
    }
}
