//! URL with credentials kept out of its printable form.
use std::fmt;

/// A repository or API location. `Display` never shows user or password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SafeUrl {
    url: String,
    /// User name, from the URL itself or from configuration.
    pub user: Option<String>,
    /// Password, from the URL itself or from configuration.
    pub passwd: Option<String>,
}

fn non_empty(s: Option<String>) -> Option<String> {
    s.filter(|v| !v.is_empty())
}

fn quote(raw: &str) -> String {
    raw.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

impl SafeUrl {
    /// Parses `url`; inline credentials take precedence over `user` / `passwd`.
    ///
    /// # Errors
    /// Fails when a password is given without a user.
    ///
    /// ```
    /// let u = gbs_rs::safe_url::SafeUrl::new("https://bob:pw@host/x", None, None).unwrap();
    /// assert_eq!(u.to_string(), "https://host/x");
    /// assert_eq!(u.full(), "https://bob:pw@host/x");
    /// ```
    pub fn new(url: &str, user: Option<String>, passwd: Option<String>) -> Result<Self, String> {
        let (mut safe, mut iu, mut ip) = (url.to_string(), None, None);
        if let Some(i) = url.find("://") {
            let start = i + 3;
            let end = url[start..]
                .find(['/', '?', '#'])
                .map_or(url.len(), |e| start + e);
            if let Some(at) = url[start..end].rfind('@') {
                let info = &url[start..start + at];
                match info.split_once(':') {
                    Some((u, p)) => (iu, ip) = (Some(u.to_string()), Some(p.to_string())),
                    None => iu = Some(info.to_string()),
                }
                safe = format!("{}{}", &url[..start], &url[start + at + 1..]);
            }
        }
        let user = non_empty(iu).or(non_empty(user));
        let passwd = non_empty(ip).or(non_empty(passwd));
        if user.is_none() && passwd.is_some() {
            return Err("No user is specified only password".into());
        }
        Ok(SafeUrl {
            url: safe,
            user,
            passwd,
        })
    }

    /// The URL without credentials.
    pub fn as_str(&self) -> &str {
        &self.url
    }

    /// True for absolute filesystem paths.
    pub fn is_local(&self) -> bool {
        self.url.starts_with('/')
    }

    /// The URL including escaped credentials, as passed to depanneur.
    pub fn full(&self) -> String {
        let (Some(user), Some(i)) = (&self.user, self.url.find("://")) else {
            return self.url.clone();
        };
        let info = match &self.passwd {
            Some(p) => format!("{}:{}", quote(user), quote(p)),
            None => quote(user),
        };
        format!("{}{info}@{}", &self.url[..i + 3], &self.url[i + 3..])
    }

    /// Resolves `rel` against this URL treated as a directory (like `urljoin`).
    pub fn join(&self, rel: &str) -> SafeUrl {
        let base = format!("{}/", self.url.trim_end_matches('/'));
        let root = match base.find("://") {
            Some(i) => base[i + 3..].find('/').map_or(base.len(), |j| i + 3 + j),
            None => 0,
        };
        let mut segs: Vec<&str> = base[root..].split('/').filter(|s| !s.is_empty()).collect();
        for s in rel.split('/') {
            match s {
                "" | "." => {}
                ".." => {
                    segs.pop();
                }
                s => segs.push(s),
            }
        }
        let trail = if (rel.ends_with('/') || rel.ends_with("..")) && !segs.is_empty() {
            "/"
        } else {
            ""
        };
        SafeUrl {
            url: format!("{}/{}{trail}", &base[..root], segs.join("/")),
            user: self.user.clone(),
            passwd: self.passwd.clone(),
        }
    }
}

impl fmt::Display for SafeUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn u(s: &str) -> SafeUrl {
        SafeUrl::new(s, None, None).unwrap()
    }
    #[test]
    fn join_resolves_dots() {
        assert_eq!(
            u("http://h/a/b/c/d").join("../../../../").as_str(),
            "http://h/"
        );
        assert_eq!(
            u("http://h/a/b").join("repodata/repomd.xml").as_str(),
            "http://h/a/b/repodata/repomd.xml"
        );
        assert_eq!(u("http://h").join("x").as_str(), "http://h/x");
    }
    #[test]
    fn credentials_are_escaped() {
        let s = SafeUrl::new("http://h/p", Some("a b".into()), Some("p@ss".into())).unwrap();
        assert_eq!(s.full(), "http://a%20b:p%40ss@h/p");
        assert!(!s.to_string().contains("ss"));
    }
    #[test]
    fn password_without_user_is_rejected() {
        assert!(SafeUrl::new("http://h", None, Some("x".into())).is_err());
    }
    #[test]
    fn local_and_user_only() {
        assert!(u("/srv/repo").is_local());
        assert_eq!(u("/srv/repo").full(), "/srv/repo");
        assert_eq!(u("https://me@h/x").full(), "https://me@h/x");
    }
    proptest::proptest! {
        #[test]
        fn display_never_leaks_password(p in "[A-Z]{12}") {
            let s = SafeUrl::new(&format!("https://user:{p}@host/path"), None, None).unwrap();
            proptest::prop_assert!(!s.to_string().contains(&p));
        }
    }
}
