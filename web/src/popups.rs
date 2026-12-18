//! Pop-up rules (`$popup`) of the content blockers' filter lists, and
//! whether a window a page opens is one of them. WebKit's content
//! blockers check a pop-up only as a load in a window of the page's own;
//! Web opens every window a page asks for as a tab (`create`, engine.c),
//! so a list's pop-up rules are checked here, before that tab is made.
//!
//! - `||ads.example^$popup`: a window opened to such an address;
//! - `$popup,third-party,domain=host.example`: any window a page on
//!   that site opens to another site (uBlock Origin's lists name file
//!   hosts so: their pop-ups go through ad domains that change daily);
//! - `@@…$popup`: one that opens all the same.
//!
//! Regular expressions are left out, as by `filters.rs`.

/// A list's pop-up rule.
#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    /// The address pattern, lower case; empty for any address.
    pattern: String,
    /// Only to another site (true), only to the same (false), either.
    third_party: Option<bool>,
    /// The sites of the page that opens it, and those it is not for.
    on: Vec<String>,
    off: Vec<String>,
    exception: bool,
}

/// The pop-up rules of a filter list.
pub fn rules(list: &str) -> Vec<Rule> {
    list.lines().filter_map(|line| rule(line.trim())).collect()
}

fn rule(line: &str) -> Option<Rule> {
    if line.is_empty() || line.starts_with('!') || line.starts_with('[') || line.contains("##") || line.contains("#@#") {
        return None;
    }
    let (exception, rest) = match line.strip_prefix("@@") {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let at = rest.rfind('$')?;
    let (pattern, options) = (&rest[..at], &rest[at + 1..]);
    if pattern.starts_with('/') && pattern.len() > 1 && pattern.ends_with('/') {
        return None;
    }
    let mut popup = false;
    let mut third_party = None;
    let mut on = Vec::new();
    let mut off = Vec::new();
    for option in options.split(',').map(str::trim) {
        match option {
            "popup" => popup = true,
            "third-party" | "3p" => third_party = Some(true),
            "~third-party" | "first-party" | "1p" => third_party = Some(false),
            "~first-party" => third_party = Some(true),
            _ => {
                let list = option.strip_prefix("domain=").or_else(|| option.strip_prefix("from="));
                let Some(list) = list else {
                    // A rule for other kinds too, or that redirects or
                    // rewrites: not a pop-up rule alone.
                    if option.starts_with("redirect") || option.starts_with("csp") || option.starts_with("removeparam") {
                        return None;
                    }
                    continue;
                };
                for domain in list.split('|').map(str::trim).filter(|d| !d.is_empty()) {
                    match domain.strip_prefix('~') {
                        Some(domain) => off.push(domain.to_ascii_lowercase()),
                        None => on.push(domain.to_ascii_lowercase()),
                    }
                }
            }
        }
    }
    if !popup || !pattern.is_ascii() {
        return None;
    }
    // An address that says almost nothing (`*`, `ad`) with no site to
    // narrow it: every pop-up would be blocked by it.
    let narrow = pattern.trim_matches('*').trim_start_matches('|').len() >= 4;
    if !narrow && on.is_empty() {
        return None;
    }
    Some(Rule {
        pattern: pattern.to_ascii_lowercase(),
        third_party,
        on,
        off,
        exception,
    })
}

/// Whether the window `address`, opened by the page at `opener`, is
/// blocked by `rules`: one of them names it, and no exception does.
pub fn blocks<'a>(rules: impl IntoIterator<Item = &'a Rule> + Clone, address: &str, opener: &str) -> bool {
    let address = address.to_ascii_lowercase();
    let opener_host = host(&opener.to_ascii_lowercase()).to_string();
    let host_of = host(&address).to_string();
    let third = site(&host_of) != site(&opener_host);
    let applies = |rule: &Rule| {
        rule.third_party.is_none_or(|wanted| wanted == third)
            && (rule.on.is_empty() || rule.on.iter().any(|d| within(&opener_host, d)))
            && !rule.off.iter().any(|d| within(&opener_host, d))
            && matches(&rule.pattern, &address, &host_of)
    };
    rules.clone().into_iter().any(|rule| !rule.exception && applies(rule))
        && !rules.into_iter().any(|rule| rule.exception && applies(rule))
}

/// An address's host: "ads.example.com" for "https://ads.example.com:8/x".
fn host(address: &str) -> &str {
    let rest = address.split_once("://").map_or(address, |(_, rest)| rest);
    let rest = rest.split(['/', '?', '#']).next().unwrap_or("");
    let rest = rest.rsplit_once('@').map_or(rest, |(_, rest)| rest);
    rest.split(':').next().unwrap_or("")
}

/// Whether `host` is `domain` or under it.
fn within(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|rest| rest.ends_with('.'))
}

/// The site a host is part of, as far as telling a third party goes: its
/// last two labels, three where the second to last is a short one under
/// a country's (`example.co.uk`).
pub fn site(host: &str) -> &str {
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    if n <= 2 {
        return host;
    }
    let keep = if labels[n - 1].len() == 2 && labels[n - 2].len() <= 3 { 3 } else { 2 };
    let skip: usize = labels[..n - keep].iter().map(|l| l.len() + 1).sum();
    &host[skip..]
}

/// Whether `address` matches an Adblock Plus pattern: `||` the host or a
/// subdomain of it, `|` the start, a trailing `|` the end, `*` anything,
/// `^` a separator or the end.
fn matches(pattern: &str, address: &str, host: &str) -> bool {
    if pattern.is_empty() || pattern == "*" {
        return true;
    }
    let (end, pattern) = match pattern.strip_suffix('|') {
        Some(rest) => (true, rest),
        None => (false, pattern),
    };
    if let Some(rest) = pattern.strip_prefix("||") {
        // Each place the host or a subdomain of it starts.
        let Some(start) = address.find(host) else {
            return false;
        };
        let mut at = start;
        loop {
            if glob(rest.as_bytes(), &address.as_bytes()[at..], end) {
                return true;
            }
            match address[at..start + host.len()].find('.') {
                Some(dot) => at += dot + 1,
                None => return false,
            }
        }
    }
    if let Some(rest) = pattern.strip_prefix('|') {
        return glob(rest.as_bytes(), address.as_bytes(), end);
    }
    (0..=address.len()).any(|at| glob(pattern.as_bytes(), &address.as_bytes()[at..], end))
}

/// `pattern` matched at the start of `text`; to its end too with `end`.
fn glob(pattern: &[u8], text: &[u8], end: bool) -> bool {
    match pattern.split_first() {
        None => !end || text.is_empty(),
        Some((b'*', rest)) => (0..=text.len()).any(|at| glob(rest, &text[at..], end)),
        Some((b'^', rest)) => match text.split_first() {
            None => glob(rest, text, end),
            Some((c, after)) => !(c.is_ascii_alphanumeric() || b"_-.%".contains(c)) && glob(rest, after, end),
        },
        Some((p, rest)) => text.first() == Some(p) && glob(rest, &text[1..], end),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blocked(list: &str, address: &str, opener: &str) -> bool {
        blocks(&rules(list), address, opener)
    }

    #[test]
    fn a_pop_up_an_ad_list_names_is_blocked() {
        let list = "||popads.example^$popup\n||ads.example^\n";
        assert!(blocked(list, "https://popads.example/go?x=1", "https://news.example/"));
        assert!(blocked(list, "https://www.popads.example/", "https://news.example/"));
        // Not a pop-up rule: a page's loads only.
        assert!(!blocked(list, "https://ads.example/", "https://news.example/"));
        assert!(!blocked(list, "https://notpopads.example/", "https://news.example/"));
    }

    #[test]
    fn a_file_host_s_pop_ups_to_other_sites_are_blocked() {
        let list = "$popup,third-party,domain=datanodes.to|mixdrop.co\n";
        assert!(blocked(list, "https://itefullofeedshen.com/Nm8y", "https://datanodes.to/download"));
        assert!(blocked(list, "https://x.example/", "https://www.mixdrop.co/f/1"));
        // Its own windows, and other sites' pop-ups, open.
        assert!(!blocked(list, "https://datanodes.to/premium", "https://datanodes.to/download"));
        assert!(!blocked(list, "https://x.example/", "https://news.example/"));
    }

    #[test]
    fn an_exception_lets_a_pop_up_open() {
        let list = "$popup,third-party,domain=host.example\n@@||accounts.example^$popup,domain=host.example\n";
        assert!(blocked(list, "https://ads.example/", "https://host.example/"));
        assert!(!blocked(list, "https://accounts.example/signin", "https://host.example/"));
    }

    #[test]
    fn a_rule_too_wide_or_of_another_kind_is_left_out() {
        assert!(rules("*$popup\n$popup\n").is_empty());
        assert!(rules("||x.example^$script,redirect=noop.js,popup\n").is_empty());
        assert!(rules("/ads\\d+/$popup\n").is_empty());
        assert!(rules("example.com##.ad\n! $popup\n").is_empty());
        assert_eq!(rules("||x.example^$popup,domain=a.example|~b.a.example\n").len(), 1);
    }

    #[test]
    fn patterns_match_as_adblock_plus_reads_them() {
        assert!(matches("||ads.example^", "https://ads.example/x", "ads.example"));
        assert!(matches("||ads.example^", "https://ads.example", "ads.example"));
        assert!(!matches("||ads.example^", "https://ads.example.org/", "ads.example.org"));
        assert!(matches("|https://go.", "https://go.example/", "go.example"));
        assert!(matches("/popunder/*.php", "https://x.example/popunder/a.php?q", "x.example"));
        assert!(matches("example.com/a|", "https://example.com/a", "example.com"));
        assert!(!matches("example.com/a|", "https://example.com/ab", "example.com"));
    }

    #[test]
    fn a_site_is_told_by_its_last_labels() {
        assert_eq!(site("www.datanodes.to"), "datanodes.to");
        assert_eq!(site("a.b.example.co.uk"), "example.co.uk");
        assert_eq!(site("localhost"), "localhost");
    }
}
