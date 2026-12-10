//! Redirect rules for the public site.
//!
//! A headless CMS doesn't serve the site, so rules are published for the frontend to apply:
//! the whole list at `GET /api/v1/redirects` (for build steps and edge middleware), or one
//! lookup at `GET /api/v1/redirects/resolve?path=`. Editors manage them at
//! `/api/admin/redirects` under the `redirects` RBAC resource.
//!
//! Rules are an exact path (`/old-post`) or a prefix ending in `*` (`/blog/*`). A `*` in the
//! target receives whatever the wildcard matched. Exact rules win, then the longest prefix.
//! There are no regular expressions, so a rule can't make matching slow.

use serde::{Deserialize, Serialize};

/// Stored with the globals, under a name no configured global can take (they're slugs).
pub const STORE_KEY: &str = "_cms_redirects";
pub const MAX_RULES: usize = 5_000;
const MAX_LEN: usize = 2_048;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Redirect {
    pub from: String,
    pub to: String,
    /// 301 when true, 302 when false.
    #[serde(default = "default_permanent")]
    pub permanent: bool,
}

fn default_permanent() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RuleError {
    pub index: usize,
    pub error: String,
}

/// Trailing slashes don't make a different page: `/a/` and `/a` match the same rule.
fn normalise(path: &str) -> &str {
    if path.len() > 1 {
        path.trim_end_matches('/')
    } else {
        path
    }
}

fn check_target(to: &str) -> Result<(), String> {
    // Browsers read `/\host` like `//host`.
    if to.starts_with("//") || to.starts_with("/\\") {
        return Err("protocol-relative targets (//host) are not allowed".into());
    }
    if to.starts_with('/') {
        return Ok(());
    }
    if let Some(rest) = to
        .strip_prefix("https://")
        .or_else(|| to.strip_prefix("http://"))
    {
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if !host.is_empty() && !host.contains(['@', '\\']) {
            return Ok(());
        }
    }
    Err("`to` must be a site path starting with / or an http(s) URL".into())
}

/// The host part of an absolute http(s) target.
fn to_host(to: &str) -> Option<&str> {
    let rest = to
        .strip_prefix("https://")
        .or_else(|| to.strip_prefix("http://"))?;
    rest.split(['/', '?', '#']).next()
}

/// Check every rule; on failure, return each bad rule's index and reason.
pub fn validate(rules: &[Redirect]) -> Result<(), Vec<RuleError>> {
    let mut errors = vec![];
    if rules.len() > MAX_RULES {
        errors.push(RuleError {
            index: MAX_RULES,
            error: format!("at most {MAX_RULES} redirects"),
        });
    }
    let mut seen = std::collections::HashSet::new();
    for (index, r) in rules.iter().enumerate() {
        let err = |e: &str| RuleError {
            index,
            error: e.to_string(),
        };
        let from = r.from.trim();
        let to = r.to.trim();
        if from.len() > MAX_LEN || to.len() > MAX_LEN {
            errors.push(err("paths are limited to 2048 characters"));
        } else if !from.starts_with('/') || from.starts_with("//") {
            errors.push(err("`from` must be a path starting with /"));
        } else if from.contains(['?', '#']) {
            errors.push(err("`from` matches paths only, without ? or #"));
        } else if from.matches('*').count() > 1 || (from.contains('*') && !from.ends_with('*')) {
            errors.push(err("`*` may appear once, at the end of `from`"));
        } else if to.contains('*') && !from.ends_with('*') {
            errors.push(err("`*` in `to` needs a `*` at the end of `from`"));
        } else if to_host(to).is_some_and(|h| h.contains('*')) {
            errors.push(err(
                "`*` in an absolute `to` must come after the host, as in https://example.com/*",
            ));
        } else if let Err(e) = check_target(to) {
            errors.push(err(&e));
        } else if !seen.insert(normalise(from).to_string()) {
            errors.push(err("another rule already has this `from`"));
        } else if !from.ends_with('*') && normalise(from) == normalise(to) {
            errors.push(err("a rule can't redirect to itself"));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// Trim whitespace so stored rules match what was validated.
pub fn clean(rules: Vec<Redirect>) -> Vec<Redirect> {
    rules
        .into_iter()
        .map(|r| Redirect {
            from: r.from.trim().to_string(),
            to: r.to.trim().to_string(),
            permanent: r.permanent,
        })
        .collect()
}

/// Where `path` (which may carry a query string) redirects to, and whether permanently.
/// The query string is kept unless the target has its own.
pub fn resolve(rules: &[Redirect], path: &str) -> Option<(String, bool)> {
    let (path_only, query) = match path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path, None),
    };
    let p = normalise(path_only);

    let hit = rules
        .iter()
        .find(|r| !r.from.ends_with('*') && normalise(&r.from) == p)
        .map(|r| (r.to.clone(), r.permanent))
        .or_else(|| {
            rules
                .iter()
                .filter_map(|r| {
                    let prefix = r.from.strip_suffix('*')?;
                    let rest = path_only.strip_prefix(prefix)?;
                    Some((prefix.len(), r, rest))
                })
                .max_by_key(|(len, _, _)| *len)
                .map(|(_, r, rest)| (r.to.replacen('*', rest, 1), r.permanent))
        })?;

    let (mut to, permanent) = hit;
    // What a wildcard matched comes from the request, so the filled-in target is checked
    // again: `/old/*` -> `/*` must not turn `/old//evil.com` into `//evil.com`.
    if check_target(&to).is_err() {
        return None;
    }
    if let Some(q) = query {
        if !q.is_empty() && !to.contains('?') {
            to.push('?');
            to.push_str(q);
        }
    }
    Some((to, permanent))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(from: &str, to: &str) -> Redirect {
        Redirect {
            from: from.into(),
            to: to.into(),
            permanent: true,
        }
    }

    #[test]
    fn exact_then_longest_prefix() {
        let rules = vec![
            r("/blog/*", "/posts/*"),
            r("/blog/special/*", "https://ex.com/s/*"),
            r("/blog/pinned", "/pinned"),
            r("/old", "/new"),
        ];
        assert_eq!(resolve(&rules, "/old").unwrap().0, "/new");
        assert_eq!(resolve(&rules, "/old/").unwrap().0, "/new");
        assert_eq!(resolve(&rules, "/blog/pinned").unwrap().0, "/pinned");
        assert_eq!(resolve(&rules, "/blog/a/b").unwrap().0, "/posts/a/b");
        assert_eq!(
            resolve(&rules, "/blog/special/x").unwrap().0,
            "https://ex.com/s/x"
        );
        assert_eq!(resolve(&rules, "/old?utm=1").unwrap().0, "/new?utm=1");
        assert!(resolve(&rules, "/other").is_none());
        assert!(resolve(&rules, "/blo").is_none());
    }

    #[test]
    fn wildcards_cannot_make_an_open_redirect() {
        let rules = vec![r("/old/*", "/*"), r("/x/*", "https://ex.com/*")];
        assert_eq!(resolve(&rules, "/old/a").unwrap().0, "/a");
        assert!(resolve(&rules, "/old//evil.com").is_none());
        assert!(resolve(&rules, "/old/\\evil.com").is_none());
        assert_eq!(resolve(&rules, "/x/p").unwrap().0, "https://ex.com/p");
        // A `*` inside the host could change the host, so it's refused when saved.
        assert!(validate(&[r("/y/*", "https://ex.com*")]).is_err());
    }

    #[test]
    fn validation_reports_each_bad_rule() {
        let rules = vec![
            r("/ok", "/fine"),
            r("no-slash", "/x"),
            r("/a*b", "/x"),
            r("/x", "javascript:alert(1)"),
            r("/y", "//evil.com"),
            r("/z", "/x/*"),
            r("/ok/", "/dup"),
            r("/same", "/same/"),
            r("/u", "https://user@evil.com"),
        ];
        let errs = validate(&rules).unwrap_err();
        let idx: Vec<_> = errs.iter().map(|e| e.index).collect();
        assert_eq!(idx, vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(validate(&rules[..1]).is_ok());
    }
}
