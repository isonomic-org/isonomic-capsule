// Copyright 2026 Anud Inc.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! Account addresses: an entry's address template, with parts the person
//! fills in (an account, a workspace, a database). The shell fills the
//! template; the engine checks the address it is given against it.
//!
//! Each part is typed: a whole host label or a whole path segment, with a
//! pattern, `[class]{min,max}`, that says which characters it may have and
//! how many. A part never holds `/`, `@`, `%`, `:`, `..` or nothing at all,
//! so a filled address cannot carry a port, credentials, another path or
//! another host. A host always ends in a fixed suffix of at least two
//! labels; where a service has several suffixes, the template lists one
//! variant per suffix, so the person never gives a free host name.

use reqwest::Url;
use serde::Deserialize;

use crate::catalogue::check_address;

/// An address with parts the person fills in.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    /// The addresses, one per fixed host suffix, each with every part
    /// once, as `{name}`.
    pub variants: Vec<String>,
    /// The parts, each typed.
    pub parts: Vec<Part>,
}

/// One part the person fills in.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// Lower-case letters and `_`, as written in braces in the variants.
    pub name: String,
    pub kind: Kind,
    /// `[class]{min,max}`: the characters the part may have (single ones
    /// and ranges such as `a-z`), and how many.
    pub pattern: String,
}

/// Where a part sits in the address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// One whole label of the host: `a-z`, `0-9` and `-`, at most 63.
    HostLabel,
    /// One whole segment of the path: letters, digits, `-`, `.`, `_` and
    /// `~`, at most 255, never `.` or `..`.
    PathSegment,
}

impl Kind {
    fn allows(self, b: u8) -> bool {
        match self {
            Kind::HostLabel => b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-',
            Kind::PathSegment => b.is_ascii_alphanumeric() || b"-._~".contains(&b),
        }
    }

    fn longest(self) -> usize {
        match self {
            Kind::HostLabel => 63,
            Kind::PathSegment => 255,
        }
    }
}

/// A part's pattern, read.
struct Pattern {
    class: Vec<(u8, u8)>,
    min: usize,
    max: usize,
}

fn pattern(text: &str, kind: Kind) -> Result<Pattern, String> {
    let bad = || format!("{text}: a pattern is [class]{{min,max}}");
    let rest = text.strip_prefix('[').ok_or_else(bad)?;
    let (class, rest) = rest.split_once(']').ok_or_else(bad)?;
    let counts = rest.strip_prefix('{').and_then(|r| r.strip_suffix('}'));
    let (min, max) = counts.and_then(|c| c.split_once(',')).ok_or_else(bad)?;
    let (min, max): (usize, usize) = match (min.parse(), max.parse()) {
        (Ok(min), Ok(max)) => (min, max),
        _ => return Err(bad()),
    };
    if min == 0 || max < min || max > kind.longest() {
        return Err(format!("{text}: from 1 to {} characters", kind.longest()));
    }
    let bytes = class.as_bytes();
    let mut ranges = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let low = bytes[at];
        let range = bytes.get(at + 1) == Some(&b'-') && at + 2 < bytes.len();
        let high = if range { bytes[at + 2] } else { low };
        if high < low || !(low..=high).all(|b| kind.allows(b)) {
            return Err(format!("{text}: a character this kind of part cannot have"));
        }
        ranges.push((low, high));
        at += if range { 3 } else { 1 };
    }
    if ranges.is_empty() {
        return Err(bad());
    }
    Ok(Pattern {
        class: ranges,
        min,
        max,
    })
}

impl Part {
    /// Whether `value` may fill this part.
    fn accepts(&self, value: &str) -> bool {
        let Ok(p) = pattern(&self.pattern, self.kind) else {
            return false;
        };
        let bytes = value.as_bytes();
        let shape = match self.kind {
            Kind::HostLabel => !value.starts_with('-') && !value.ends_with('-'),
            Kind::PathSegment => !value.contains(".."),
        };
        shape
            && (p.min..=p.max).contains(&bytes.len())
            && bytes
                .iter()
                .all(|b| self.kind.allows(*b) && p.class.iter().any(|(l, h)| (l..=h).contains(&b)))
    }
}

/// A variant, split: its host labels and its path segments, each a fixed
/// text or a part's name.
enum Piece<'a> {
    Fixed(&'a str),
    Part(&'a str),
}

fn piece(text: &str) -> Result<Piece<'_>, String> {
    match text.strip_prefix('{').and_then(|t| t.strip_suffix('}')) {
        Some(name) if !name.contains(['{', '}']) => Ok(Piece::Part(name)),
        _ if text.contains(['{', '}']) => Err(format!(
            "{text}: a part is a whole host label or a whole path segment"
        )),
        _ => Ok(Piece::Fixed(text)),
    }
}

type Split<'a> = (Vec<Piece<'a>>, Vec<Piece<'a>>);

fn split(variant: &str) -> Result<Split<'_>, String> {
    let rest = variant
        .strip_prefix("https://")
        .ok_or_else(|| format!("{variant}: not an https:// address"))?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if host.contains(['@', ':', '%']) {
        return Err(format!("{variant}: a host with credentials or a port"));
    }
    let labels = host.split('.').map(piece).collect::<Result<_, _>>()?;
    let path = path.trim_end_matches('/');
    let segments = if path.is_empty() {
        Vec::new()
    } else {
        path[1..].split('/').map(piece).collect::<Result<_, _>>()?
    };
    Ok((labels, segments))
}

impl Template {
    /// Refused in plain words unless the template is well formed.
    pub(crate) fn check(&self) -> Result<(), String> {
        if self.variants.is_empty() || self.parts.is_empty() {
            return Err("a template has variants and parts".into());
        }
        for (i, part) in self.parts.iter().enumerate() {
            let named = !part.name.is_empty()
                && part
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b == b'_');
            if !named {
                return Err(format!(
                    "{}: a part is named in lower-case letters",
                    part.name
                ));
            }
            if self.parts[..i].iter().any(|p| p.name == part.name) {
                return Err(format!("{}: a part is listed twice", part.name));
            }
            pattern(&part.pattern, part.kind)?;
        }
        for variant in &self.variants {
            self.check_variant(variant)?;
        }
        Ok(())
    }

    fn check_variant(&self, variant: &str) -> Result<(), String> {
        let (labels, segments) = split(variant)?;
        let mut used: Vec<&str> = Vec::new();
        for (pieces, kind) in [(&labels, Kind::HostLabel), (&segments, Kind::PathSegment)] {
            for p in pieces.iter() {
                match p {
                    Piece::Part(name) => {
                        let part = self
                            .part(name)
                            .ok_or_else(|| format!("{variant}: {name} is not one of the parts"))?;
                        if part.kind != kind || used.contains(name) {
                            return Err(format!("{variant}: {name} is out of place"));
                        }
                        used.push(name);
                    }
                    Piece::Fixed(text) => {
                        let fine = !text.is_empty()
                            && *text != "."
                            && !text.contains("..")
                            && text.bytes().all(|b| kind.allows(b));
                        if !fine {
                            return Err(format!("{variant}: {text:?} is not plain"));
                        }
                    }
                }
            }
        }
        if used.len() != self.parts.len() {
            return Err(format!("{variant}: every part, once"));
        }
        let suffix = labels.iter().rev().take(2);
        if labels.len() < 3 || suffix.into_iter().any(|l| matches!(l, Piece::Part(_))) {
            return Err(format!("{variant}: the host ends in a fixed suffix"));
        }
        let filled = self.parts.iter().fold(variant.to_string(), |text, part| {
            text.replace(&format!("{{{}}}", part.name), "a")
        });
        check_address(&filled)
    }

    fn part(&self, name: &str) -> Option<&Part> {
        self.parts.iter().find(|p| p.name == name)
    }

    /// Whether `raw` (read as `given`) is one of the variants filled with
    /// parts their patterns accept: the same scheme, the fixed host labels
    /// and path segments, the default port, and nothing more.
    pub(crate) fn matches(&self, raw: &str, given: &Url) -> bool {
        // Before the address was read: `..` and escapes would be undone,
        // and `@` could hide credentials.
        if raw.contains("..") || raw.contains(['%', '@', '\\']) {
            return false;
        }
        let plain = given.username().is_empty()
            && given.password().is_none()
            && given.query().is_none()
            && given.fragment().is_none();
        let (Some(host), true) = (given.host_str(), plain) else {
            return false;
        };
        if given.scheme() != "https" || given.port().is_some() {
            return false;
        }
        let labels: Vec<&str> = host.split('.').collect();
        let path = given.path().trim_end_matches('/');
        let segments: Vec<&str> = match path.strip_prefix('/') {
            Some(p) if !p.is_empty() => p.split('/').collect(),
            _ => Vec::new(),
        };
        self.variants.iter().any(|variant| {
            let Ok((want_labels, want_segments)) = split(variant) else {
                return false;
            };
            self.fits(&want_labels, &labels, true) && self.fits(&want_segments, &segments, false)
        })
    }

    fn fits(&self, want: &[Piece<'_>], got: &[&str], host: bool) -> bool {
        want.len() == got.len()
            && want.iter().zip(got).all(|(w, g)| match w {
                Piece::Fixed(text) if host => text.eq_ignore_ascii_case(g),
                Piece::Fixed(text) => text == g,
                Piece::Part(name) => self.part(name).is_some_and(|p| p.accepts(g)),
            })
    }
}

#[cfg(test)]
#[path = "template_tests.rs"]
mod tests;
