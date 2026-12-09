//! A small cookie jar (RFC 6265 matching, without the public suffix list): store
//! `Set-Cookie` headers and pick the cookies to send with a request.

use paralysis_workspace::StoredCookie;

/// The parts of a URL cookies care about.
struct Target {
    secure: bool,
    host: String,
    path: String,
}

fn target(url: &str) -> Option<Target> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = if host.starts_with('[') {
        host.split_once(']').map_or(host, |(h, _)| h).trim_start_matches('[')
    } else {
        host.split(':').next().unwrap_or(host)
    };
    let path = rest[end..].split(['?', '#']).next().unwrap_or_default();
    Some(Target {
        secure: scheme.eq_ignore_ascii_case("https"),
        host: host.to_ascii_lowercase(),
        path: if path.is_empty() { "/".into() } else { path.to_string() },
    })
}

fn domain_matches(cookie: &StoredCookie, host: &str) -> bool {
    host == cookie.domain || (!cookie.host_only && host.ends_with(&format!(".{}", cookie.domain)))
}

fn path_matches(cookie_path: &str, path: &str) -> bool {
    path == cookie_path
        || (path.starts_with(cookie_path) && (cookie_path.ends_with('/') || path[cookie_path.len()..].starts_with('/')))
}

/// The directory of a request path, the default cookie path.
fn default_path(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(ix) => path[..ix].to_string(),
    }
}

/// Parse an HTTP date (`Wed, 21 Oct 2026 07:28:00 GMT`) to unix seconds.
fn parse_http_date(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split([' ', ',', '-']).filter(|p| !p.is_empty()).collect();
    // Weekday, day, month, year, time, zone (the weekday may be missing).
    let parts = if parts.first().is_some_and(|p| p.chars().all(char::is_alphabetic)) { &parts[1..] } else { &parts[..] };
    let day: i64 = parts.first()?.parse().ok()?;
    let month = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"]
        .iter()
        .position(|m| parts.get(1).is_some_and(|p| p.to_ascii_lowercase().starts_with(m)))? as i64
        + 1;
    let mut year: i64 = parts.get(2)?.parse().ok()?;
    if year < 100 {
        year += if year < 70 { 2000 } else { 1900 };
    }
    let mut time = parts.get(3)?.split(':').map(|n| n.parse::<i64>().ok());
    let (h, m, s) = (time.next()??, time.next()??, time.next().flatten().unwrap_or(0));
    // Days since the epoch (civil from days, Howard Hinnant).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + m * 60 + s)
}

/// Store the `Set-Cookie` header `header`, received from `url` at `now` (unix
/// seconds). An expired cookie removes the stored one.
pub fn store(jar: &mut Vec<StoredCookie>, url: &str, header: &str, now: i64) {
    let Some(target) = target(url) else { return };
    let mut parts = header.split(';');
    let Some((name, value)) = parts.next().and_then(|pair| pair.split_once('=')) else { return };
    let mut cookie = StoredCookie {
        name: name.trim().to_string(),
        value: value.trim().trim_matches('"').to_string(),
        domain: target.host.clone(),
        host_only: true,
        path: default_path(&target.path),
        ..Default::default()
    };
    if cookie.name.is_empty() {
        return;
    }
    let mut max_age = None;
    for attribute in parts {
        let (key, value) = attribute.split_once('=').map_or((attribute, ""), |(k, v)| (k, v));
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "domain" if !value.is_empty() => {
                let domain = value.trim_start_matches('.').to_ascii_lowercase();
                // A response may only set cookies for its own domain or a parent of it.
                if target.host != domain && !target.host.ends_with(&format!(".{domain}")) {
                    return;
                }
                cookie.domain = domain;
                cookie.host_only = false;
            }
            "path" if value.starts_with('/') => cookie.path = value.to_string(),
            "expires" => cookie.expires = cookie.expires.or(parse_http_date(value)),
            "max-age" => max_age = value.parse::<i64>().ok(),
            "secure" => cookie.secure = true,
            "httponly" => cookie.http_only = true,
            _ => {}
        }
    }
    if let Some(seconds) = max_age {
        cookie.expires = Some(now + seconds);
    }
    jar.retain(|c| !(c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path));
    if cookie.expires.is_none_or(|expires| expires > now) {
        jar.push(cookie);
    }
}

/// The `Cookie` header value for a request to `url`, if any cookie matches.
pub fn header(jar: &[StoredCookie], url: &str, now: i64) -> Option<String> {
    let target = target(url)?;
    let mut matching: Vec<&StoredCookie> = jar
        .iter()
        .filter(|c| c.expires.is_none_or(|e| e > now))
        .filter(|c| !c.secure || target.secure)
        .filter(|c| domain_matches(c, &target.host) && path_matches(&c.path, &target.path))
        .collect();
    // Longer paths first, as browsers do.
    matching.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
    let pairs: Vec<String> = matching.iter().map(|c| format!("{}={}", c.name, c.value)).collect();
    (!pairs.is_empty()).then(|| pairs.join("; "))
}

/// Drop expired cookies.
pub fn prune(jar: &mut Vec<StoredCookie>, now: i64) {
    jar.retain(|c| c.expires.is_none_or(|e| e > now));
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    #[test]
    fn stores_and_matches() {
        let mut jar = Vec::new();
        store(&mut jar, "https://api.example.com/v1/login", "session=abc; Path=/; HttpOnly; Secure", NOW);
        store(&mut jar, "https://api.example.com/v1/login", "pref=dark", NOW);
        store(&mut jar, "https://api.example.com/", "wide=1; Domain=.example.com", NOW);
        store(&mut jar, "https://api.example.com/", "evil=1; Domain=other.com", NOW);
        assert_eq!(jar.len(), 3);
        assert_eq!(jar[1].path, "/v1");

        assert_eq!(header(&jar, "https://api.example.com/v1/me?x=1", NOW).as_deref(), Some("pref=dark; session=abc; wide=1"));
        assert_eq!(header(&jar, "http://api.example.com/v1/me", NOW).as_deref(), Some("pref=dark; wide=1"));
        assert_eq!(header(&jar, "https://www.example.com/v1", NOW).as_deref(), Some("wide=1"));
        assert_eq!(header(&jar, "https://api.example.com/v10", NOW).as_deref(), Some("session=abc; wide=1"));
        assert_eq!(header(&jar, "https://elsewhere.test/", NOW), None);
    }

    #[test]
    fn expires_and_replaces() {
        let mut jar = Vec::new();
        store(&mut jar, "http://x.test/", "a=1; Max-Age=60", NOW);
        assert_eq!(header(&jar, "http://x.test/", NOW + 30).as_deref(), Some("a=1"));
        assert_eq!(header(&jar, "http://x.test/", NOW + 61), None);
        store(&mut jar, "http://x.test/", "a=2", NOW);
        assert_eq!(jar.len(), 1);
        assert_eq!(jar[0].value, "2");
        store(&mut jar, "http://x.test/", "a=gone; Expires=Thu, 01 Jan 1970 00:00:00 GMT", NOW);
        assert!(jar.is_empty());
        store(&mut jar, "http://x.test/", "b=1; Expires=Wed, 21 Oct 2099 07:28:00 GMT", NOW);
        assert_eq!(jar[0].expires, Some(4_096_250_880));
        prune(&mut jar, 5_000_000_000);
        assert!(jar.is_empty());
    }
}
