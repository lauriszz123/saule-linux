//! Ad-blocking filter lists (EasyList's form, Adblock Plus's syntax)
//! made into content-blocker rules as WebKit takes them: a JSON list of
//! triggers and actions (WebKit's `WebKitUserContentFilterStore`, Safari's
//! content blockers).
//!
//! What WebKit's rules can say is taken; what they cannot is left out,
//! and the list still blocks the rest:
//!
//! - `||ads.example.com^`, `|https://x/`, `/banner/*.gif`: what a page
//!   loads from such an address, blocked;
//! - `$third-party`, `$script`, `$image`, `$domain=a.com|~b.com`: on which
//!   pages, and what kind of thing. A rule that names no kind blocks what
//!   a page loads (frames in it among them), never the page opened nor a
//!   window it opens: those only with `$popup` (a window). Blocked whole,
//!   a page opened from an address an ad list names (a file host, a link
//!   shortener) showed "content blocked" in its place, and a download
//!   button opening such a window did nothing;
//! - `*$script,3p,domain=host.example`: an address of any kind, where the
//!   rule names its sites (uBlock Origin blocks every other site's
//!   scripts so on a file host whose own pages draw a click trap over the
//!   download button); `denyallow=google.com|gstatic.com`: those let
//!   alone (the robot check the next page asks for);
//! - `@@…`: an exception, the rules before it not applied (all exceptions
//!   come after every block, as WebKit reads its list in order);
//! - `##.ad-box`, `example.com##.banner`: parts of a page hidden;
//! - `example.com#@#.ad-box`: a part hidden everywhere left alone there
//!   (sites look for such a part, hidden, to tell an ad blocker is on);
//! - `@@||example.com^$generichide`: none of what is hidden everywhere
//!   hidden there, only what names the site (`$elemhide`: nothing
//!   hidden there). EasyList lets a site alone so where hiding what other
//!   sites show breaks it (a file host's download button).
//!
//! Left out: regular expressions (`/…/`), rules that rewrite or redirect
//! (`$redirect`, `$csp`, `$removeparam`), scriptlets and the extended
//! selectors of uBlock Origin and AdGuard (`#?#`, `#$#`, `##+js`,
//! `:has-text`), and an exception to what one site hides.

/// Selectors of the same pages hidden together, as one rule: one rule a
/// selector was tens of thousands of rules, each WebKit checks.
const SELECTORS_A_RULE: usize = 200;

/// A list's rules in WebKit's JSON, and how many there are. Text that is
/// already WebKit's JSON (it starts with `[`) is kept as it is.
pub fn convert(list: &str) -> (String, usize) {
    // `[{`: JSON; `[Adblock Plus 2.0]`: a filter list's first line.
    let json = list.trim_start().strip_prefix('[').is_some_and(|rest| matches!(rest.trim_start().chars().next(), Some('{' | ']')));
    if json {
        let count = list.matches("\"trigger\"").count();
        return (list.to_string(), count);
    }
    let mut blocks = Vec::new();
    let mut exceptions = Vec::new();
    // Selectors hidden on every page, and on some only (by their domains).
    let mut everywhere: Vec<String> = Vec::new();
    let mut somewhere: Vec<(String, Vec<String>)> = Vec::new();
    // Parts hidden everywhere but left alone on some sites, by selector;
    // none of what is hidden everywhere hidden on some (`generic`), and
    // nothing hidden on some (`all`).
    let mut left_alone: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let mut nowhere: Vec<String> = Vec::new();
    let mut generic: Vec<String> = Vec::new();
    let mut all: Vec<String> = Vec::new();
    for line in list.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
            continue;
        }
        if let Some((domains, selector)) = unhiding(line) {
            match domains {
                Some(domains) => left_alone.entry(selector).or_default().extend(domains),
                None => nowhere.push(selector),
            }
            continue;
        }
        if let Some((domain, whole)) = hiding_off(line) {
            if whole {
                all.push(domain);
            } else {
                generic.push(domain);
            }
            continue;
        }
        if let Some((domains, selector)) = hiding(line) {
            if domains.is_empty() {
                everywhere.push(selector);
            } else {
                somewhere.push((selector, domains));
            }
            continue;
        }
        if line.contains("##") || line.contains("#@#") || line.contains("#?#") || line.contains("#$#") {
            continue;
        }
        match network(line) {
            Some((rule, true)) => exceptions.push(rule),
            Some((rule, false)) => blocks.push(rule),
            None => {}
        }
    }
    // What is hidden first, and the sites that let it alone after it;
    // what is blocked after all that, so letting hiding alone never lets
    // a block go.
    let mut rules = Vec::new();
    let (plain, kept_off): (Vec<String>, Vec<String>) = everywhere
        .into_iter()
        .filter(|selector| !nowhere.contains(selector))
        .partition(|selector| !left_alone.contains_key(selector));
    for group in plain.chunks(SELECTORS_A_RULE) {
        rules.push(format!(
            "{{\"trigger\":{{\"url-filter\":\".*\"}},\"action\":{{\"type\":\"css-display-none\",\"selector\":{}}}}}",
            quoted(&group.join(", "))
        ));
    }
    for selector in kept_off {
        let mut off = left_alone[&selector].clone();
        off.sort();
        off.dedup();
        rules.push(format!(
            "{{\"trigger\":{{\"url-filter\":\".*\",\"unless-domain\":{}}},\"action\":{{\"type\":\"css-display-none\",\"selector\":{}}}}}",
            list_of(&off),
            quoted(&selector)
        ));
    }
    if let Some(rule) = let_alone(&generic) {
        rules.push(rule);
    }
    // Those of the same sites together, in the order their sites came.
    let mut by_sites: Vec<(Vec<String>, Vec<String>)> = Vec::new();
    let mut at: std::collections::HashMap<Vec<String>, usize> = std::collections::HashMap::new();
    for (selector, domains) in somewhere {
        match at.get(&domains) {
            Some(&i) => by_sites[i].1.push(selector),
            None => {
                at.insert(domains.clone(), by_sites.len());
                by_sites.push((domains, vec![selector]));
            }
        }
    }
    for (domains, selectors) in &by_sites {
        for group in selectors.chunks(SELECTORS_A_RULE) {
            rules.push(format!(
                "{{\"trigger\":{{\"url-filter\":\".*\",\"if-domain\":{}}},\"action\":{{\"type\":\"css-display-none\",\"selector\":{}}}}}",
                list_of(domains),
                quoted(&group.join(", "))
            ));
        }
    }
    if let Some(rule) = let_alone(&all) {
        rules.push(rule);
    }
    rules.extend(blocks);
    rules.extend(exceptions);
    // A block with sites let alone after it (`denyallow`) is several.
    let count = rules.iter().map(|rule| rule.matches("{\"trigger\":").count()).sum();
    (format!("[{}]", rules.join(",\n")), count)
}

/// What came before not applied on `sites`' pages: None for no sites.
fn let_alone(sites: &[String]) -> Option<String> {
    if sites.is_empty() {
        return None;
    }
    let mut sites = sites.to_vec();
    sites.sort();
    sites.dedup();
    Some(format!(
        "{{\"trigger\":{{\"url-filter\":\".*\",\"if-domain\":{}}},\"action\":{{\"type\":\"ignore-previous-rules\"}}}}",
        list_of(&sites)
    ))
}

/// An exception to hiding (`domains#@#selector`): the sites it is for,
/// as WebKit names them (None: every site), and its selector.
fn unhiding(line: &str) -> Option<(Option<Vec<String>>, String)> {
    let (domains, selector) = line.split_once("#@#")?;
    if selector.is_empty() {
        return None;
    }
    let mut on = Vec::new();
    for domain in domains.split(',').map(str::trim).filter(|d| !d.is_empty()) {
        if !domain.starts_with('~') {
            on.push(domain_name(domain)?);
        }
    }
    if on.is_empty() {
        return (domains.trim().is_empty()).then(|| (None, selector.to_string()));
    }
    Some((Some(on), selector.to_string()))
}

/// A site hiding is let alone on (`@@||example.com^$generichide`): the
/// site, as WebKit names it, and whether nothing at all is hidden there
/// (`$elemhide`) or only what is hidden everywhere is not.
fn hiding_off(line: &str) -> Option<(String, bool)> {
    let rest = line.strip_prefix("@@")?;
    let (pattern, options) = rest.rsplit_once('$')?;
    let mut whole = None;
    for option in options.split(',').map(str::trim) {
        match option {
            "generichide" | "ghide" => whole = whole.or(Some(false)),
            "elemhide" | "ehide" => whole = Some(true),
            _ => {}
        }
    }
    let whole = whole?;
    let host = pattern.strip_prefix("||")?.trim_end_matches('^').trim_end_matches('/');
    Some((domain_name(host)?, whole))
}

/// An element-hiding rule (`domains##selector`): its domains, as WebKit
/// names them (`*example.com`, the site and its subdomains), and its
/// selector. None for anything else, or one WebKit's CSS cannot take.
fn hiding(line: &str) -> Option<(Vec<String>, String)> {
    let (domains, selector) = line.split_once("##")?;
    if selector.is_empty()
        || selector.starts_with('+')
        || selector.starts_with('^')
        || selector.contains(":-abp-")
        || selector.contains(":has-text")
        || selector.contains(":contains")
        || selector.contains(":style(")
        || selector.contains(":xpath(")
        || selector.contains(":matches-")
        || selector.contains(":upward(")
        || selector.contains(":remove(")
        || selector.contains(":min-text-length")
        || selector.contains(":watch-attr")
        || selector.contains(":others(")
        || !selector.is_ascii()
    {
        return None;
    }
    // Only where it is on some sites, not on others: WebKit takes one or
    // the other for a rule, and a rule kept off some sites, on every
    // other, hides too much.
    let mut on = Vec::new();
    for domain in domains.split(',').map(str::trim).filter(|d| !d.is_empty()) {
        if domain.starts_with('~') {
            continue;
        }
        on.push(domain_name(domain)?);
    }
    if on.is_empty() && !domains.trim().is_empty() {
        return None;
    }
    Some((on, selector.to_string()))
}

/// `example.com` as WebKit's `if-domain` takes it: itself and its
/// subdomains. None for a domain WebKit cannot name (`*.example.*`).
fn domain_name(domain: &str) -> Option<String> {
    let domain = domain.trim_start_matches("*.");
    let fine = !domain.is_empty()
        && domain.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        && !domain.ends_with('.');
    fine.then(|| format!("*{}", domain.to_ascii_lowercase()))
}

/// A blocking rule, or an exception (true): its JSON. None for one WebKit
/// cannot say.
fn network(line: &str) -> Option<(String, bool)> {
    let (exception, rest) = match line.strip_prefix("@@") {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    // A regular expression: not WebKit's kind of one.
    if rest.starts_with('/') && rest.len() > 1 && rest.ends_with('/') {
        return None;
    }
    let (pattern, options) = match rest.rfind('$') {
        Some(at) if !rest[at + 1..].contains('/') => (&rest[..at], &rest[at + 1..]),
        _ => (rest, ""),
    };
    let mut trigger = Vec::new();
    let mut kinds: Vec<&str> = Vec::new();
    let mut not_kinds: Vec<&str> = Vec::new();
    let mut whole_page = false;
    let mut on_sites = false;
    let mut allowed: Vec<&str> = Vec::new();
    for option in options.split(',').map(str::trim).filter(|o| !o.is_empty()) {
        let (not, name) = match option.strip_prefix('~') {
            Some(name) => (true, name),
            None => (false, option),
        };
        match name {
            "third-party" | "3p" => {
                let load = if not { "first-party" } else { "third-party" };
                trigger.push(format!("\"load-type\":[\"{load}\"]"));
            }
            "first-party" | "1p" => {
                let load = if not { "third-party" } else { "first-party" };
                trigger.push(format!("\"load-type\":[\"{load}\"]"));
            }
            "match-case" => trigger.push("\"url-filter-is-case-sensitive\":true".to_string()),
            "document" | "doc" if exception && !not => whole_page = true,
            _ if name.starts_with("denyallow=") && !not => {
                allowed.extend(name["denyallow=".len()..].split('|').filter(|d| !d.is_empty()));
            }
            _ if name.starts_with("domain=") => {
                let (on, off) = domains_of(&name["domain=".len()..])?;
                // WebKit takes one or the other; where both are said,
                // the sites it is on.
                if !on.is_empty() {
                    on_sites = true;
                    trigger.push(format!("\"if-domain\":{}", list_of(&on)));
                } else if !off.is_empty() {
                    trigger.push(format!("\"unless-domain\":{}", list_of(&off)));
                }
            }
            _ => {
                let kind = resource_type(name)?;
                if not {
                    not_kinds.push(kind);
                } else {
                    kinds.push(kind);
                }
            }
        }
    }
    if kinds.is_empty() && (!not_kinds.is_empty() || !exception) {
        kinds = ALL_TYPES.iter().copied().filter(|k| !not_kinds.contains(k)).collect();
    }
    if !kinds.is_empty() {
        kinds.sort_unstable();
        kinds.dedup();
        let list: Vec<String> = kinds.iter().map(|k| format!("\"{k}\"")).collect();
        trigger.push(format!("\"resource-type\":[{}]", list.join(",")));
    }
    // A site let alone whole (`@@||site^$document`): nothing blocked on
    // its pages.
    if whole_page {
        let host = pattern.trim_start_matches("||").trim_end_matches('^').trim_end_matches('/');
        let domain = domain_name(host)?;
        return Some((
            format!(
                "{{\"trigger\":{{\"url-filter\":\".*\",\"if-domain\":[{}]}},\"action\":{{\"type\":\"ignore-previous-rules\"}}}}",
                quoted(&domain)
            ),
            true,
        ));
    }
    // Any address, on the sites it names alone: everywhere, it would
    // block all.
    let filter = match url_filter(pattern) {
        Some(filter) => filter,
        None if on_sites && pattern.trim_matches('*').is_empty() => ".*".to_string(),
        None => return None,
    };
    let rule = |filter: &str, action: &str| {
        let mut trigger = trigger.clone();
        trigger.insert(0, format!("\"url-filter\":{}", quoted(filter)));
        format!("{{\"trigger\":{{{}}},\"action\":{{\"type\":\"{action}\"}}}}", trigger.join(","))
    };
    if exception {
        return (allowed.is_empty()).then(|| (rule(&filter, "ignore-previous-rules"), true));
    }
    // The sites `denyallow` names let alone right after it, on the same
    // pages, for the same kinds.
    let mut rules = vec![rule(&filter, "block")];
    for site in allowed {
        rules.push(rule(&url_filter(&format!("||{site}^"))?, "ignore-previous-rules"));
    }
    Some((rules.join(",\n"), false))
}

/// WebKit's kinds of thing a page loads: what a rule that names none
/// blocks. Not the page opened (`top-document`) nor a window it opens
/// (`popup`).
const ALL_TYPES: [&str; 11] = [
    "child-document",
    "fetch",
    "font",
    "image",
    "media",
    "other",
    "ping",
    "script",
    "style-sheet",
    "svg-document",
    "websocket",
];

/// An option's kind of thing as WebKit names it; None for an option this
/// does not know, and the rule is left out.
fn resource_type(option: &str) -> Option<&'static str> {
    Some(match option {
        "script" => "script",
        "image" => "image",
        "stylesheet" | "css" => "style-sheet",
        "font" => "font",
        "media" => "media",
        "xmlhttprequest" | "xhr" => "fetch",
        "subdocument" | "frame" => "child-document",
        "popup" => "popup",
        "ping" | "beacon" => "ping",
        "websocket" => "websocket",
        "object" | "object-subrequest" | "other" => "other",
        _ => return None,
    })
}

/// `$domain=a.com|~b.com`: the sites it is on, and off.
fn domains_of(list: &str) -> Option<(Vec<String>, Vec<String>)> {
    let mut on = Vec::new();
    let mut off = Vec::new();
    for domain in list.split('|').filter(|d| !d.is_empty()) {
        match domain.strip_prefix('~') {
            Some(domain) => off.push(domain_name(domain)?),
            None => on.push(domain_name(domain)?),
        }
    }
    Some((on, off))
}

/// An address pattern as WebKit's `url-filter`, a regular expression of
/// the kind it takes (no `|`, no `{n}`, ASCII only). None for a pattern
/// too wide to block by (`*`, or nothing) or one it cannot take.
fn url_filter(pattern: &str) -> Option<String> {
    if !pattern.is_ascii() || pattern.trim_matches('*').len() < 3 {
        return None;
    }
    let mut out = String::new();
    let mut rest = pattern;
    if let Some(after) = rest.strip_prefix("||") {
        // The site and every subdomain of it, by any scheme.
        out.push_str("^[^:]+://+([^:/]+\\.)?");
        rest = after;
    } else if let Some(after) = rest.strip_prefix('|') {
        out.push('^');
        rest = after;
    }
    let (rest, anchored_end) = match rest.strip_suffix('|') {
        Some(rest) => (rest, true),
        None => (rest, false),
    };
    for c in rest.chars() {
        match c {
            '*' => out.push_str(".*"),
            // A separator: anything but a letter, a digit or `_-.%`. The
            // address's end, which it also stands for, has a `/` or more
            // after a host in the address WebKit checks.
            '^' => out.push_str("[^a-zA-Z0-9_.%-]"),
            '.' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '\\' | '$' | '|' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    if anchored_end {
        out.push('$');
    }
    Some(out)
}

fn list_of(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|i| quoted(i)).collect();
    format!("[{}]", quoted.join(","))
}

/// Text as a JSON string.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ad_server_is_blocked_on_every_page() {
        let (json, count) = convert("[Adblock Plus 2.0]\n! EasyList\n||ads.example.com^\n");
        assert_eq!(count, 1);
        assert_eq!(
            json,
            "[{\"trigger\":{\"url-filter\":\"^[^:]+://+([^:/]+\\\\.)?ads\\\\.example\\\\.com[^a-zA-Z0-9_.%-]\",\"resource-type\":[\"child-document\",\"fetch\",\"font\",\"image\",\"media\",\"other\",\"ping\",\"script\",\"style-sheet\",\"svg-document\",\"websocket\"]},\"action\":{\"type\":\"block\"}}]"
        );
    }

    #[test]
    fn a_page_opened_or_a_window_it_opens_is_never_blocked_unless_the_rule_says_so() {
        // A file host an ad list names: what pages load from it blocked,
        // the page itself opened, and a window opened to it.
        let (rule, _) = network("||filehost.example^").unwrap();
        assert!(!rule.contains("\"top-document\""));
        assert!(!rule.contains("\"document\""));
        assert!(!rule.contains("\"popup\""));
        assert!(rule.contains("\"child-document\""));
        // Windows only where the rule says so; frames as frames.
        let (rule, _) = network("||popunder.example^$popup").unwrap();
        assert!(rule.contains("\"resource-type\":[\"popup\"]"));
        let (rule, _) = network("||ads.example^$subdocument").unwrap();
        assert!(rule.contains("\"resource-type\":[\"child-document\"]"));
        // An exception that names no kind still lets everything through.
        let (rule, _) = network("@@||good.example^").unwrap();
        assert!(!rule.contains("resource-type"));
    }

    #[test]
    fn options_say_where_and_what() {
        let (rule, exception) = network("/banner/*.gif$image,third-party,domain=news.com|~ok.news.com").unwrap();
        assert!(!exception);
        assert_eq!(
            rule,
            "{\"trigger\":{\"url-filter\":\"/banner/.*\\\\.gif\",\"load-type\":[\"third-party\"],\"if-domain\":[\"*news.com\"],\"resource-type\":[\"image\"]},\"action\":{\"type\":\"block\"}}"
        );
        // Every kind but scripts.
        let (rule, _) = network("||cdn.ads.net^$~script").unwrap();
        assert!(rule.contains("\"resource-type\":[\"child-document\",\"fetch\",\"font\",\"image\",\"media\",\"other\",\"ping\",\"style-sheet\",\"svg-document\",\"websocket\"]"));
        // What WebKit cannot do: left out.
        assert!(network("||ads.com^$redirect=noopjs").is_none());
        assert!(network("/ads[0-9]+\\.js/").is_none());
        assert!(network("*").is_none());
        assert!(network("||ünicode.com^").is_none());
    }

    #[test]
    fn a_file_host_has_other_sites_scripts_blocked_but_those_it_lets_alone() {
        let (json, count) = convert("*$script,3p,denyallow=google.com|gstatic.com,domain=datanodes.to\n*$script\n$3p\n");
        assert_eq!(count, 3);
        let rules: Vec<&str> = json.trim_matches(|c| c == '[' || c == ']').split(",\n").collect();
        assert_eq!(
            rules[0],
            "{\"trigger\":{\"url-filter\":\".*\",\"load-type\":[\"third-party\"],\"if-domain\":[\"*datanodes.to\"],\"resource-type\":[\"script\"]},\"action\":{\"type\":\"block\"}}"
        );
        assert_eq!(
            rules[1],
            "{\"trigger\":{\"url-filter\":\"^[^:]+://+([^:/]+\\\\.)?google\\\\.com[^a-zA-Z0-9_.%-]\",\"load-type\":[\"third-party\"],\"if-domain\":[\"*datanodes.to\"],\"resource-type\":[\"script\"]},\"action\":{\"type\":\"ignore-previous-rules\"}}"
        );
        assert!(rules[2].contains("gstatic"));
        // An exception that lets sites alone is not one WebKit can say.
        assert!(network("@@*$script,denyallow=x.com,domain=a.com").is_none());
    }

    #[test]
    fn exceptions_come_after_every_block() {
        let (json, count) = convert("@@||good.com/ads.js\n||ads.com^\n@@||site.org^$document\n");
        assert_eq!(count, 3);
        let block = json.find("\"block\"").unwrap();
        let ignore = json.find("ignore-previous-rules").unwrap();
        assert!(block < ignore);
        assert!(json.contains("{\"trigger\":{\"url-filter\":\".*\",\"if-domain\":[\"*site.org\"]},\"action\":{\"type\":\"ignore-previous-rules\"}}"));
    }

    #[test]
    fn parts_of_pages_are_hidden() {
        let list = "##.ad-box\n###sponsored\nnews.com,~m.news.com##.banner\n~only.com##.skip\nsite.com##div:has-text(Ad)\nexample.org#@#.ad-box\nnews.com##.promo\n";
        let (json, count) = convert(list);
        // What is hidden everywhere together, but what example.org needs
        // apart; the two on news.com together.
        assert_eq!(count, 3);
        assert!(json.contains("\"selector\":\"#sponsored\""));
        assert!(json.contains("\"unless-domain\":[\"*example.org\"]},\"action\":{\"type\":\"css-display-none\",\"selector\":\".ad-box\""));
        assert!(json.contains("\"if-domain\":[\"*news.com\"]},\"action\":{\"type\":\"css-display-none\",\"selector\":\".banner, .promo\"}"));
        assert!(!json.contains("has-text"));
        assert!(!json.contains(".skip"));
    }

    #[test]
    fn webkits_own_rules_are_kept_as_they_are() {
        let own = "[{\"trigger\":{\"url-filter\":\"ads\"},\"action\":{\"type\":\"block\"}}]";
        assert_eq!(convert(own), (own.to_string(), 1));
    }

    #[test]
    fn a_selector_with_quotes_is_kept_whole() {
        let (json, _) = convert("##a[href^=\"https://ad.\"]\n");
        assert!(json.contains("\"selector\":\"a[href^=\\\"https://ad.\\\"]\""));
    }

    #[test]
    fn a_site_easylist_lets_alone_has_nothing_hidden_that_other_sites_have() {
        let list = "##.download-box\n@@||megaup.net^$generichide\ndownload.megaup.net##.promo\n||ads.com^\n";
        let (json, _) = convert(list);
        let hide = json.find(".download-box").unwrap();
        let alone = json.find("\"if-domain\":[\"*megaup.net\"]},\"action\":{\"type\":\"ignore-previous-rules\"").unwrap();
        let own = json.find(".promo").unwrap();
        let block = json.find("ads\\\\.com").unwrap();
        assert!(hide < alone && alone < own && alone < block, "{json}");
    }

    #[test]
    fn a_site_with_hiding_off_has_nothing_hidden_and_still_has_ads_blocked() {
        let (json, _) = convert("site.org##.ad\n@@||site.org^$elemhide\n||ads.com^\n");
        let own = json.find(".ad\"").unwrap();
        let alone = json.find("\"if-domain\":[\"*site.org\"]},\"action\":{\"type\":\"ignore-previous-rules\"").unwrap();
        let block = json.find("\"block\"").unwrap();
        assert!(own < alone && alone < block, "{json}");
    }

    #[test]
    fn a_part_hidden_everywhere_is_left_alone_where_a_site_needs_it() {
        let (json, _) = convert("##.ad-top\n##.banner\ntechy.com,dawn.com#@#.ad-top\n##.gone\n#@#.gone\n");
        assert!(json.contains("{\"trigger\":{\"url-filter\":\".*\",\"unless-domain\":[\"*dawn.com\",\"*techy.com\"]},\"action\":{\"type\":\"css-display-none\",\"selector\":\".ad-top\"}}"), "{json}");
        assert!(json.contains("\"selector\":\".banner\""), "{json}");
        assert!(!json.contains(".gone"), "{json}");
    }
}
