//! `old_secrets.rs`: an app that waits for the answer, and one that cannot.

use super::super::{tests::*, Place, GONE, IS_LOCKED, LOGIN};
use super::*;
use crate::media::Value;

const OLD: &str = "#2\n@?\t1\t5\t6\ttext/plain\tMail, Ada\t6f6e65\tserver\tmail\tuser\tada\n\
    @?\t2\t5\t6\ttext/plain\tMail, Bob\t74776f\tserver\tmail\tuser\tbob\n\
    @?\t3\t5\t6\ttext/plain\tgit\t7468726565\tserver\tgit\n\
    @linux.chat\t4\t5\t6\ttext/plain\tChat\t63\tserver\tchat\n";

struct Kept(std::path::PathBuf);

impl Kept {
    fn new(name: &str) -> Kept {
        let folder = std::env::temp_dir().join(format!("saule-old-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("new"), OLD).unwrap();
        Kept(folder)
    }

    /// The bridge, started.
    fn ring(&self) -> Keyring {
        Keyring::new(Place::Both(self.0.join("new"), self.0.join("old")))
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn path(number: u64) -> String {
    format!("{LOGIN}/{number}")
}

fn search(ring: &mut Keyring, who: &str, wanted: &[(&str, &str)]) -> Body {
    ring.called(who, ROOT, SERVICE, "SearchItems", &[pairs_of(wanted)], 9).unwrap()
}

fn found(open: &[u64], locked: &[u64]) -> Body {
    let paths = |numbers: &[u64]| numbers.iter().map(|n| path(*n)).collect::<Vec<_>>();
    let (open, locked) = (paths(open), paths(locked));
    Body::default().paths(open.iter().map(String::as_str)).paths(locked.iter().map(String::as_str))
}

fn unlock(ring: &mut Keyring, who: &str, numbers: &[u64]) -> Body {
    let objects = Value::List(numbers.iter().map(|n| text(&path(*n))).collect());
    ring.called(who, ROOT, SERVICE, "Unlock", &[objects], 9).unwrap()
}

fn completed(numbers: &[u64]) -> Body {
    let paths: Vec<String> = numbers.iter().map(|n| path(*n)).collect();
    Body::default()
        .with("b", |out| crate::body::number(out, numbers.is_empty().into()))
        .with("v", |out| variant(out, "ao", |out| strings(out, paths.iter().map(String::as_str))))
}

const MAIL: [(&str, &str); 1] = [("server", "mail")];

#[test]
fn an_app_that_can_wait_is_given_them_once_allowed() {
    let kept = Kept::new("allowed");
    let mut ring = kept.ring();
    assert_eq!(search(&mut ring, "linux.mail", &MAIL), found(&[], &[1, 2]));
    assert_eq!(ring.to_ask_for_test(), ["linux.mail"], "one question for both");
    // Meanwhile it is told no more than it said itself.
    let first = path(1);
    for (member, body) in [("GetSecret", vec![text("/s")]), ("Delete", vec![]), ("SetSecret", vec![secret("x")])] {
        assert_eq!(ring.called("linux.mail", &first, ITEM, member, &body, 9), Err(IS_LOCKED), "{member}");
    }
    let about = ring.called("linux.mail", &first, super::super::PROPERTIES, "GetAll", &[text(ITEM)], 9).unwrap();
    let says = |word: &[u8]| about.bytes.windows(word.len()).any(|one| one == word);
    assert!(says(b"mail") && !says(b"ada") && !says(b"Ada") && !says(b"one"));
    let secrets = ring.called("linux.mail", ROOT, SERVICE, "GetSecrets", &[Value::List(vec![text(&first)]), text("/s")], 9).unwrap();
    assert!(!secrets.bytes.windows(3).any(|one| one == b"one"));
    // Another app, which looked for nothing, knows nothing of them.
    assert_eq!(ring.called("linux.other", &first, ITEM, "GetSecret", &[text("/s")], 9), Err(GONE));

    let prompt = format!("{ROOT}/prompt/1");
    assert_eq!(unlock(&mut ring, "linux.mail", &[1, 2]), Body::default().paths([]).path(&prompt));
    assert_eq!(ring.called("linux.other", &prompt, PROMPT, "Prompt", &[text("")], 9), Err(GONE));
    ring.caller = ":1.7".into();
    ring.called("linux.mail", &prompt, PROMPT, "Prompt", &[text("")], 9).unwrap();
    assert!(ring.old.said.is_empty(), "nobody has answered");
    ring.answered("linux.mail", "yes");
    assert_eq!(ring.old.said, [(":1.7".to_string(), prompt, completed(&[1, 2]))]);
    assert!(ring.old.prompts.is_empty() && ring.old.questions.is_empty());

    // Its own from here on, and after a restart.
    let mut ring = kept.ring();
    assert_eq!(search(&mut ring, "linux.mail", &MAIL), found(&[1, 2], &[]));
    assert_eq!(search(&mut ring, "linux.other", &MAIL), found(&[], &[]));
    assert!(ring.to_ask_for_test().is_empty());
}

#[test]
fn an_app_that_cannot_wait_finds_it_the_next_time() {
    let kept = Kept::new("next");
    let mut ring = kept.ring();
    assert_eq!(search(&mut ring, "linux.git", &[("server", "git")]), found(&[], &[3]));
    // It looks on, and there is still one question.
    for _ in 0..50 {
        search(&mut ring, "linux.git", &[("server", "git")]);
    }
    assert_eq!(ring.to_ask_for_test(), ["linux.git"]);
    assert!(ring.to_ask_for_test().is_empty());
    ring.answered("linux.git", "yes");
    assert!(ring.old.said.is_empty());
    assert_eq!(search(&mut ring, "linux.git", &[("server", "git")]), found(&[3], &[]));
}

#[test]
fn refused_it_is_kept_for_another_app() {
    let kept = Kept::new("refused");
    let mut ring = kept.ring();
    search(&mut ring, "linux.a", &MAIL);
    unlock(&mut ring, "linux.a", &[1, 2]);
    ring.caller = ":1.8".into();
    ring.called("linux.a", &format!("{ROOT}/prompt/1"), PROMPT, "Prompt", &[text("")], 9).unwrap();
    ring.to_ask_for_test();
    ring.answered("linux.a", "no");
    assert_eq!(ring.old.said, [(":1.8".to_string(), format!("{ROOT}/prompt/1"), completed(&[]))]);
    // Looking again is no question, nor is looking for another, until the
    // system starts again: only whether it is still refused.
    for wanted in [&MAIL[..], &[("server", "git")]] {
        search(&mut ring, "linux.a", wanted);
        assert_eq!(ring.to_ask(), [("linux.a".to_string(), true)]);
        ring.answered("linux.a", "no");
        assert!(ring.old.questions.is_empty());
        assert_eq!(ring.called("linux.a", &path(1), ITEM, "GetSecret", &[text("/s")], 9), Err(GONE));
    }
    let mut ring = kept.ring();
    search(&mut ring, "linux.a", &MAIL);
    assert_eq!(ring.to_ask(), [("linux.a".to_string(), true)]);
    ring.answered("linux.a", "");
    search(&mut ring, "linux.a", &[("server", "git")]);
    search(&mut ring, "linux.b", &MAIL);
    assert_eq!(ring.to_ask(), [("linux.a".to_string(), false), ("linux.b".to_string(), false)]);
    ring.answered("linux.b", "yes");
    let mut ring = kept.ring();
    assert_eq!(search(&mut ring, "linux.b", &MAIL), found(&[1, 2], &[]));
    assert!(!std::fs::read_to_string(kept.0.join("new")).unwrap().contains("linux.a"));
}

#[test]
fn put_away_it_is_asked_about_the_next_time() {
    let kept = Kept::new("away");
    let mut ring = kept.ring();
    search(&mut ring, "linux.a", &MAIL);
    ring.to_ask_for_test();
    ring.answered("linux.a", "");
    // Unlocked only now, there is nothing to wait for.
    assert_eq!(unlock(&mut ring, "linux.a", &[1]), Body::default().paths([]).path("/"));
    assert_eq!(search(&mut ring, "linux.a", &MAIL), found(&[], &[1, 2]));
    // A prompt asked for after the answer completes at once.
    unlock(&mut ring, "linux.a", &[1]);
    ring.to_ask_for_test();
    ring.answered("linux.a", "");
    ring.caller = ":1.9".into();
    ring.called("linux.a", &format!("{ROOT}/prompt/1"), PROMPT, "Prompt", &[text("")], 9).unwrap();
    assert_eq!(ring.old.said, [(":1.9".to_string(), format!("{ROOT}/prompt/1"), completed(&[]))]);
}

#[test]
fn an_app_that_gives_up_is_let_go_and_the_question_stays() {
    let kept = Kept::new("dismissed");
    let mut ring = kept.ring();
    search(&mut ring, "linux.a", &MAIL);
    unlock(&mut ring, "linux.a", &[1]);
    ring.caller = ":1.9".into();
    ring.called("linux.a", &format!("{ROOT}/prompt/1"), PROMPT, "Dismiss", &[], 9).unwrap();
    assert_eq!(ring.old.said.len(), 1);
    assert_eq!(ring.old.questions.len(), 1);
    // Prompts nobody waits at do not pile up.
    for _ in 0..500 {
        unlock(&mut ring, "linux.a", &[1]);
    }
    assert!(ring.old.prompts.len() <= MOST);
}

#[test]
fn only_what_an_app_describes_is_asked_about() {
    let kept = Kept::new("described");
    let mut ring = kept.ring();
    assert_eq!(search(&mut ring, "linux.a", &[]), found(&[], &[]));
    assert_eq!(search(&mut ring, "linux.a", &[("server", "other")]), found(&[], &[]));
    // Another app's own is not there for it, nor is there for one with no
    // name to ask with.
    assert_eq!(search(&mut ring, "linux.a", &[("server", "chat")]), found(&[], &[]));
    assert_eq!(search(&mut ring, "bus./usr/libexec/x", &MAIL), found(&[], &[]));
    assert!(ring.to_ask_for_test().is_empty());
    // By the collection, as some libraries do.
    let some = ring.called("linux.a", LOGIN, COLLECTION, "SearchItems", &[pairs_of(&MAIL)], 9).unwrap();
    assert_eq!(some, Body::default().paths([path(1).as_str(), path(2).as_str()]));
}

/// Two searches of one app, for different ones: one after the other.
#[test]
fn one_question_of_an_app_at_a_time() {
    let kept = Kept::new("two");
    let mut ring = kept.ring();
    search(&mut ring, "linux.a", &[("user", "ada")]);
    search(&mut ring, "linux.a", &MAIL);
    assert_eq!(ring.to_ask_for_test(), ["linux.a"]);
    ring.answered("linux.a", "yes");
    assert_eq!(search(&mut ring, "linux.a", &MAIL), found(&[1], &[2]));
    assert_eq!(ring.to_ask_for_test(), ["linux.a"]);
    ring.answered("linux.a", "no");
    search(&mut ring, "linux.a", &MAIL);
    assert_eq!(ring.to_ask(), [("linux.a".to_string(), true)], "no question");
}

fn refuse(ring: &mut Keyring, who: &str, wanted: &[(&str, &str)]) {
    search(ring, who, wanted);
    assert_eq!(ring.to_ask(), [(who.to_string(), false)]);
    ring.answered(who, "no");
}

#[test]
fn let_ask_again_in_settings_it_is_asked_as_it_looks() {
    let kept = Kept::new("again");
    let mut ring = kept.ring();
    refuse(&mut ring, "linux.a", &MAIL);
    for restarted in [false, true] {
        if restarted {
            ring = kept.ring();
        }
        assert_eq!(search(&mut ring, "linux.a", &MAIL), found(&[], &[1, 2]));
        unlock(&mut ring, "linux.a", &[1, 2]);
        ring.caller = ":1.8".into();
        let prompt = format!("{ROOT}/prompt/{}", ring.old.count);
        ring.called("linux.a", &prompt, PROMPT, "Prompt", &[text("")], 9).unwrap();
        assert_eq!(ring.to_ask(), [("linux.a".to_string(), true)]);
        ring.answered("linux.a", "ask");
        assert!(ring.old.said.is_empty(), "it waits for the answer itself");
        assert!(!std::fs::read_to_string(kept.0.join("new")).unwrap().contains("linux.a"));
        assert_eq!(ring.to_ask(), [("linux.a".to_string(), false)]);
        ring.answered("linux.a", if restarted { "yes" } else { "no" });
        let given: &[u64] = if restarted { &[1, 2] } else { &[] };
        assert_eq!(std::mem::take(&mut ring.old.said), [(":1.8".to_string(), prompt, completed(given))]);
    }
}

/// One search that finds one refused before and one that was not.
#[test]
fn what_was_refused_before_does_not_keep_the_rest() {
    let kept = Kept::new("rest");
    let mut ring = kept.ring();
    refuse(&mut ring, "linux.a", &[("user", "ada")]);
    for word in ["no", "ask"] {
        let mut ring = kept.ring();
        search(&mut ring, "linux.a", &MAIL);
        assert_eq!(ring.to_ask(), [("linux.a".to_string(), true)]);
        ring.answered("linux.a", word);
        assert_eq!(ring.to_ask(), [("linux.a".to_string(), false)], "one question");
        ring.answered("linux.a", "yes");
        assert!(ring.to_ask().is_empty() && ring.old.questions.is_empty());
        let all: &[u64] = if word == "ask" { &[1, 2] } else { &[2] };
        assert_eq!(ring.items().iter().filter(|item| item.owner == "linux.a").map(|item| item.number).collect::<Vec<_>>(), all);
        ring.items().iter_mut().filter(|item| item.owner == "linux.a" && item.number == 2).for_each(|item| item.owner = "?".into());
        ring.keep().unwrap();
    }
}
