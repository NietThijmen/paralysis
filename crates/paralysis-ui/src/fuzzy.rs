//! Fuzzy matching for the sidebar filter and the palettes: the query's characters
//! must appear in order; matches at word starts and in runs score higher.

/// How well `query` matches `text`, higher is better; `None` when it does not match.
/// An empty query matches everything with score 0.
pub fn score(query: &str, text: &str) -> Option<i32> {
    let query: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).flat_map(char::to_lowercase).collect();
    if query.is_empty() {
        return Some(0);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut score = 0;
    let mut qi = 0;
    let mut previous: Option<usize> = None;
    for (i, c) in chars.iter().enumerate() {
        if qi == query.len() {
            break;
        }
        if c.to_lowercase().eq(std::iter::once(query[qi])) {
            score += 1;
            let word_start = i == 0 || matches!(chars[i - 1], '/' | '-' | '_' | ' ' | '.') || (chars[i - 1].is_lowercase() && c.is_uppercase());
            if word_start {
                score += 8;
            }
            match previous {
                Some(p) if p + 1 == i => score += 5,
                Some(p) => score -= ((i - p - 1) as i32).min(5),
                None => score -= (i as i32).min(5),
            }
            previous = Some(i);
            qi += 1;
        }
    }
    (qi == query.len()).then(|| score * 4 - chars.len() as i32 / 8)
}

/// Indices of `items` that match `query`, best first; ties keep their order.
pub fn rank<'a>(query: &str, items: impl IntoIterator<Item = &'a str>) -> Vec<usize> {
    let mut scored: Vec<(usize, i32)> =
        items.into_iter().enumerate().filter_map(|(ix, text)| score(query, text).map(|s| (ix, s))).collect();
    scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    scored.into_iter().map(|(ix, _)| ix).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_in_order() {
        assert!(score("gt", "get").is_some());
        assert!(score("tg", "get").is_none());
        assert!(score("", "anything") == Some(0));
        assert!(score("BASIC", "auth/basic").is_some());
    }

    #[test]
    fn prefers_word_starts_and_runs() {
        let items = ["debugging/not-found", "basics/post-form", "auth/bearer", "basics/post-json"];
        assert_eq!(rank("pj", items)[0], 3);
        assert_eq!(rank("bear", items)[0], 2);
        assert_eq!(rank("nf", items), vec![0]);
    }
}
