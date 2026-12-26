//! Release tag ordering shared by latest-tag selection and update checks.

use std::cmp::Ordering;

fn split_version(version: &str) -> (&str, Option<&str>) {
    let without_build = version.split_once('+').map_or(version, |(head, _)| head);
    match without_build.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
        _ => (without_build, None),
    }
}

fn compare_alnum_segment(a: &str, b: &str) -> Ordering {
    match (a.parse::<u64>(), b.parse::<u64>()) {
        (Ok(na), Ok(nb)) => na.cmp(&nb),
        _ => {
            let mut ia = split_alpha_digit(a);
            let mut ib = split_alpha_digit(b);
            loop {
                match (ia.next(), ib.next()) {
                    (Some((pa, is_num_a)), Some((pb, is_num_b))) => {
                        let ord = if is_num_a && is_num_b {
                            // Release tags can contain numbers wider than u64.
                            let a = pa.trim_start_matches('0');
                            let b = pb.trim_start_matches('0');
                            a.len().cmp(&b.len()).then_with(|| a.cmp(b))
                        } else {
                            pa.cmp(pb)
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    (Some(_), None) => return Ordering::Greater,
                    (None, Some(_)) => return Ordering::Less,
                    (None, None) => return Ordering::Equal,
                }
            }
        }
    }
}

fn split_alpha_digit(s: &str) -> impl Iterator<Item = (&str, bool)> {
    let mut rest = s;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let is_digit = first.is_ascii_digit();
        let end = rest
            .char_indices()
            .find(|&(_, ch)| ch.is_ascii_digit() != is_digit)
            .map_or(rest.len(), |(idx, _)| idx);
        let (head, tail) = rest.split_at(end);
        rest = tail;
        Some((head, is_digit))
    })
}

pub(super) fn compare_versions(a: &str, b: &str) -> Ordering {
    let (core_a, pre_a) = split_version(a);
    let (core_b, pre_b) = split_version(b);

    let mut sa = core_a.split('.');
    let mut sb = core_b.split('.');
    loop {
        match (sa.next(), sb.next()) {
            (Some(pa), Some(pb)) => {
                let ord = compare_alnum_segment(pa, pb);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(pa), None) if pa.parse::<u64>().ok() == Some(0) => {}
            (None, Some(pb)) if pb.parse::<u64>().ok() == Some(0) => {}
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => break,
        }
    }

    // Per SemVer, a prerelease always precedes the corresponding stable release.
    match (pre_a, pre_b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(pa), Some(pb)) => {
            let mut pa_parts = pa.split(['.', '-']);
            let mut pb_parts = pb.split(['.', '-']);
            loop {
                match (pa_parts.next(), pb_parts.next()) {
                    (Some(x), Some(y)) => {
                        let ord = compare_alnum_segment(x, y);
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    (Some(_), None) => return Ordering::Greater,
                    (None, Some(_)) => return Ordering::Less,
                    (None, None) => break,
                }
            }
            Ordering::Equal
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_numerically() {
        assert_eq!(
            compare_versions("1.18446744073709551616", "1.1"),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions("1-rc18446744073709551616", "1-rc2"),
            Ordering::Greater
        );
        assert_eq!(compare_versions("0.26.1", "0.27.10"), Ordering::Less);
        assert_eq!(compare_versions("0.27.10", "0.27.10"), Ordering::Equal);
        assert_eq!(compare_versions("4.1.3", "4.0.1"), Ordering::Greater);
        assert_eq!(compare_versions("0.10.20", "0.17.0"), Ordering::Less);
        assert_eq!(compare_versions("1.2.3-rc1", "1.2.3"), Ordering::Less);
        assert_eq!(
            compare_versions("1.2.3-alpha", "1.2.3-beta"),
            Ordering::Less
        );
        assert_eq!(compare_versions("1.2.3-rc2", "1.2.3-rc10"), Ordering::Less);
        assert_eq!(compare_versions("1.2", "1.2.0"), Ordering::Equal);
        assert_eq!(
            compare_versions("1.2.3+build1", "1.2.3+build2"),
            Ordering::Equal
        );
    }
}
