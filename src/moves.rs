//! Recognising a moved or renamed file: a Track that left the Library paired with the one it now is.
//! Only describes and compares; the Library store does the rewriting.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

/// What is known of a Track that can still be recognised at another path.
#[derive(Debug, Clone)]
pub struct Traits {
    pub id: String,
    pub tags: Tags,
    pub duration_ms: Option<i64>,
    pub mtime: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Tags {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_no: Option<i64>,
    pub disc_no: Option<i64>,
}

/// What has to be equal for two Tracks to be one. The length always does, to the millisecond.
#[derive(Clone, Copy)]
pub struct Same {
    tags: bool,
    mtime: bool,
    name: bool,
}

const fn same(tags: bool, mtime: bool, name: bool) -> Same {
    Same { tags, mtime, name }
}

/// Untouched by the move, and described the same. Safe even for a file that may only be out of reach.
pub const UNTOUCHED: &[Same] = &[same(true, true, true), same(true, true, false)];
/// Described the same. Copying to another disk can change the mtime.
pub const DESCRIBED: &[Same] = &[same(true, true, true), same(true, true, false), same(true, false, true), same(true, false, false)];
/// Also a file without tags, whose title and album came from the path that changed.
pub const ANY: &[Same] =
    &[same(true, true, true), same(true, true, false), same(true, false, true), same(true, false, false), same(false, true, false)];

fn file_name(id: &str) -> &str {
    id.rsplit(['/', '\\']).next().unwrap_or(id)
}

type Key<'a> = (i64, Option<&'a Tags>, Option<i64>, Option<&'a str>);

fn key(t: &Traits, by: Same) -> Option<Key<'_>> {
    let duration = t.duration_ms.filter(|d| *d > 0)?;
    // 0 is what the scanner writes when it couldn't tell.
    let mtime = if by.mtime { Some(t.mtime.filter(|m| *m > 0)?) } else { None };
    Some((duration, by.tags.then_some(&t.tags), mtime, by.name.then(|| file_name(&t.id))))
}

/// Pairs `(old id, new id)`, trying each of `rules` in turn. A pair is only made when there is one candidate on
/// each side: with two lookalikes there is no telling which is which.
pub fn pair(old: &[Traits], new: &[Traits], rules: &[Same]) -> Vec<(String, String)> {
    let (mut old_done, mut new_done) = (HashSet::new(), HashSet::new());
    let mut pairs = Vec::new();
    for by in rules {
        let mut groups: HashMap<Key, (Vec<&str>, Vec<&str>)> = HashMap::new();
        for t in old.iter().filter(|t| !old_done.contains(t.id.as_str())) {
            if let Some(k) = key(t, *by) {
                groups.entry(k).or_default().0.push(&t.id);
            }
        }
        for t in new.iter().filter(|t| !new_done.contains(t.id.as_str())) {
            // Only where an old one is waiting: `new` can be the whole Library.
            if let Some(group) = key(t, *by).and_then(|k| groups.get_mut(&k)) {
                group.1.push(&t.id);
            }
        }
        for (from, to) in groups.into_values() {
            if let ([from], [to]) = (from.as_slice(), to.as_slice()) {
                old_done.insert(*from);
                new_done.insert(*to);
                pairs.push((from.to_string(), to.to_string()));
            }
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn traits(id: &str, title: &str, duration_ms: i64, mtime: i64) -> Traits {
        let tags = Tags { title: title.into(), artist: "A".into(), album: None, album_artist: None, track_no: None, disc_no: None };
        Traits { id: format!("local:{id}"), tags, duration_ms: Some(duration_ms), mtime: Some(mtime) }
    }

    fn paired(old: &[Traits], new: &[Traits], rules: &[Same]) -> Vec<(String, String)> {
        let mut p = pair(old, new, rules);
        p.sort();
        p.into_iter().map(|(a, b)| (a.replace("local:", ""), b.replace("local:", ""))).collect()
    }

    fn p(a: &str, b: &str) -> (String, String) {
        (a.into(), b.into())
    }

    #[test]
    fn a_file_is_recognised_by_its_tags_or_by_its_untouched_mtime() {
        let old = [traits("/a/1.mp3", "One", 1000, 5), traits("/a/2.mp3", "Two", 2000, 5)];
        let new = [traits("/b/1.mp3", "One", 1000, 9), traits("/b/x.mp3", "x", 2000, 5)];
        assert_eq!(paired(&old, &new, ANY), [p("/a/1.mp3", "/b/1.mp3"), p("/a/2.mp3", "/b/x.mp3")]);
        assert_eq!(paired(&old, &new, DESCRIBED), [p("/a/1.mp3", "/b/1.mp3")]);
        assert!(paired(&old, &new, UNTOUCHED).is_empty());
    }

    #[test]
    fn lookalikes_are_told_apart_by_mtime_then_name_or_left_alone() {
        let old = [traits("/a/1.mp3", "Intro", 1000, 5), traits("/a/2.mp3", "Intro", 1000, 6)];
        let new = [traits("/b/2.mp3", "Intro", 1000, 6), traits("/b/1.mp3", "Intro", 1000, 7)];
        assert_eq!(paired(&old, &new, ANY), [p("/a/1.mp3", "/b/1.mp3"), p("/a/2.mp3", "/b/2.mp3")]);

        let twice = [traits("/b/1.mp3", "Intro", 1000, 5), traits("/c/1.mp3", "Intro", 1000, 5)];
        assert!(paired(&old[..1], &twice, ANY).is_empty());
    }

    #[test]
    fn a_different_or_unknown_length_is_never_the_same_track() {
        let old = [traits("/a/1.mp3", "One", 1000, 5)];
        assert!(paired(&old, &[traits("/b/1.mp3", "One", 1001, 5)], ANY).is_empty());
        let unknown = |id| Traits { duration_ms: None, ..traits(id, "One", 0, 5) };
        assert!(paired(&[unknown("/a/1.mp3")], &[unknown("/b/1.mp3")], ANY).is_empty());
    }

    #[test]
    fn an_unknown_mtime_proves_nothing() {
        assert!(paired(&[traits("/a/1.mp3", "One", 1000, 0)], &[traits("/b/1.mp3", "x", 1000, 0)], ANY).is_empty());
    }
}
