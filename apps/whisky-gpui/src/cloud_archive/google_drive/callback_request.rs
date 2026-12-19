//! The browser must address exactly the listener used for this consent flow.
pub(super) fn target<'a>(head: &'a str, listener_authority: &str) -> Option<&'a str> {
    let mut lines = head.split("\r\n");
    let mut fields = lines.next()?.split_ascii_whitespace();
    let (Some("GET"), Some(target), Some("HTTP/1.1" | "HTTP/1.0"), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return None;
    };

    let mut found_host = false;
    for line in lines {
        let (name, value) = line.split_once(':')?;
        // Do not interpret malformed or folded headers as independent fields.
        if name.is_empty() || name.bytes().any(|b| b.is_ascii_whitespace()) {
            return None;
        }
        if name.eq_ignore_ascii_case("host") {
            if found_host || value.trim_matches([' ', '\t']) != listener_authority {
                return None;
            }
            found_host = true;
        }
    }
    found_host.then_some(target)
}

#[cfg(test)]
mod tests {
    use super::target;

    #[test]
    fn accepts_one_host_matching_the_bound_port() {
        let head = "GET /?state=test HTTP/1.1\r\nAccept: */*\r\nhOsT:\t127.0.0.1:49152 ";
        assert_eq!(target(head, "127.0.0.1:49152"), Some("/?state=test"));
    }

    #[test]
    fn rejects_missing_wrong_or_repeated_authority() {
        let authority = "127.0.0.1:49152";
        for headers in [
            "", "\r\nAccept: */*", "\r\nHost: localhost:49152", "\r\nHost: 127.0.0.1:49153",
            "\r\nHost: 127.0.0.1:49152\r\nHost: 127.0.0.1:49152",
            "\r\nHost: 127.0.0.1:49152\r\n Host: localhost",
        ] {
            let head = format!("GET /?state=test HTTP/1.1{headers}");
            assert_eq!(target(&head, authority), None);
        }
    }
}
