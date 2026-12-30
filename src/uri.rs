//! `file://` URIs, as drag and drop and the desktop portal hand them over.

/// The local path a `file://` URI names. None for other schemes, other hosts, broken escapes and
/// names that are not UTF-8, as a wrong path would be worse than none.
pub fn file_path(uri: &str) -> Option<String> {
    let scheme = uri.get(..7)?;
    if !scheme.eq_ignore_ascii_case("file://") {
        return None;
    }
    let rest = &uri[7..];
    let slash = rest.find('/')?;
    let (host, path) = rest.split_at(slash);
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    percent_decode(path)
}

fn percent_decode(s: &str) -> Option<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            out.push((hi * 16 + lo) as u8);
        } else {
            out.push(b);
        }
    }
    let path = String::from_utf8(out).ok()?;
    (!path.contains('\0')).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_file_uris() {
        let ok = |uri: &str, path: &str| assert_eq!(file_path(uri).as_deref(), Some(path), "{uri}");
        ok("file:///tmp/a.torrent", "/tmp/a.torrent");
        ok("file:///home/me/%E4%B8%8B%E8%BD%BD/my%20file.torrent", "/home/me/下载/my file.torrent");
        ok("file:///home/me/下载/a.torrent", "/home/me/下载/a.torrent");
        ok("file:///tmp/100%25%20done%2541", "/tmp/100% done%41");
        ok("file:///tmp/a%23b%3Fc+d", "/tmp/a#b?c+d");
        ok("file:///tmp/end%2f", "/tmp/end/");
        ok("file://localhost/tmp/a", "/tmp/a");
        ok("FILE:///tmp/a", "/tmp/a");
        ok("file:///", "/");
    }

    #[test]
    fn refuses_what_is_not_a_local_path() {
        for uri in [
            "",
            "file://",
            "/tmp/a",
            "sftp://host/tmp/a",
            "file://otherhost/tmp/a",
            "file:///tmp/%",
            "file:///tmp/%4",
            "file:///tmp/%zz",
            "file:///tmp/%+1",
            "file:///tmp/%ff%fe",
            "file:///tmp/%00",
            "下载下载",
        ] {
            assert_eq!(file_path(uri), None, "{uri}");
        }
    }
}
