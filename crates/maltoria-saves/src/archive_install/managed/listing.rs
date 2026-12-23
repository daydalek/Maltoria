//! Read only ordinary file/directory records from the pinned technical format.
//! A new property never silently changes the inferred kind of an element.
use super::{ManagedIssue, invalid};
use std::{collections::BTreeSet, io};
pub(super) struct Entry {
    pub name: String,
    pub directory: bool,
    pub size: u64,
    pub encrypted: bool,
    pub crc: Option<u32>,
    pub solid: bool,
    pub needs_external: bool,
}
pub(super) fn parse(bytes: &[u8]) -> Result<Vec<Entry>, ManagedIssue> {
    let raw = std::str::from_utf8(bytes).map_err(|_| invalid("non-UTF8 archive listing"))?;
    let text = raw.strip_prefix("\nEnter password:\n").unwrap_or(raw);
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    for record in text
        .strip_suffix("\n\n")
        .ok_or_else(|| invalid("truncated entry listing"))?
        .split("\n\n")
    {
        if items.len() >= super::MAX_ENTRIES {
            return Err(invalid("archive entry budget exceeded").into());
        }
        let mut rows = record.split('\n');
        let name = rows
            .next()
            .and_then(|s| s.strip_prefix("Path = "))
            .filter(|s| !s.is_empty() && crate::portable_relative(s) && !s.contains('\u{fffd}'))
            .ok_or_else(|| invalid("non-portable archive member"))?;
        let (mut size, mut attrs, mut folder, mut crc) = (None, None, None, None);
        let (mut encrypted, mut solid, mut needs_external) = (false, false, false);
        let mut seen = BTreeSet::new();
        for line in rows {
            let (k, v) = line
                .split_once(" = ")
                .ok_or_else(|| invalid("unexpected archive listing"))?;
            if k == "Path" || !seen.insert(k) || v.chars().any(char::is_control) {
                return Err(invalid("ambiguous archive property").into());
            }
            match k {
                "Size" => {
                    size = Some(
                        v.parse::<u64>()
                            .map_err(|_| invalid("invalid member length"))?,
                    )
                }
                "Folder" => folder = Some(flag(v)?),
                "Encrypted" => encrypted = flag(v)?,
                "Solid" => solid = flag(v)?,
                "Attributes" => attrs = Some(v),
                "CRC" if !v.is_empty() => {
                    if v.len() != 8 {
                        return Err(invalid("invalid entry checksum").into());
                    }
                    crc = Some(
                        u32::from_str_radix(v, 16)
                            .map_err(|_| invalid("invalid entry checksum"))?,
                    );
                }
                "Symbolic Link" | "Hard Link" | "Copy Link" | "NT Reparse" | "Reparse"
                | "Alternate Stream" | "Anti" | "Deleted" | "Is Alt Stream"
                    if !matches!(v, "" | "-") =>
                {
                    return Err(invalid("non-regular archive entry").into());
                }
                // A known capability that cannot be represented by a portable
                // game install; only offer fallback after all path validation.
                "NT Security" if !v.is_empty() => needs_external = true,
                "CRC" | "Modified" | "Packed Size" | "Created" | "Accessed" | "Method"
                | "Block" | "Host OS" | "Version" | "Characteristics" | "Volume Index"
                | "Offset" | "Comment" | "Split Before" | "Split After" | "Host Name"
                | "Volume" | "Volumes" | "Checksum" | "NT Security" | "Symbolic Link"
                | "Hard Link" | "Copy Link" | "NT Reparse" | "Reparse" | "Alternate Stream"
                | "Anti" | "Deleted" | "Is Alt Stream" => {}
                _ if v.is_empty() => {}
                _ => return Err(invalid("unrecognized archive item property").into()),
            }
        }
        let size = size.ok_or_else(|| invalid("missing member length"))?;
        let (attr_dir, typed) = kind(attrs.unwrap_or(""))?;
        if typed && folder.is_some_and(|v| v != attr_dir) {
            return Err(invalid("inconsistent member kind").into());
        }
        let directory = folder.unwrap_or(attr_dir);
        if directory && size != 0 {
            return Err(invalid("non-empty directory entry").into());
        }
        items.push(Entry {
            name: name.into(),
            directory,
            size,
            encrypted,
            crc,
            solid,
            needs_external,
        });
    }
    Ok(items)
}
fn flag(v: &str) -> io::Result<bool> {
    match v {
        "+" => Ok(true),
        "-" => Ok(false),
        _ => Err(invalid("invalid archive flag")),
    }
}
fn kind(attrs: &str) -> io::Result<(bool, bool)> {
    let (mut dir, mut typed) = (false, false);
    for word in attrs.split_ascii_whitespace() {
        if word.len() >= 10
            && matches!(
                word.as_bytes()[0],
                b'-' | b'd' | b'l' | b'c' | b'b' | b'f' | b'p' | b's'
            )
        {
            let d = match word.as_bytes()[0] {
                b'-' => false,
                b'd' => true,
                _ => return Err(invalid("non-regular Unix member")),
            };
            if typed && d != dir {
                return Err(invalid("conflicting member attributes"));
            }
            dir = d;
            typed = true;
        } else {
            if !word.bytes().all(|c| b".DRHSAITNC".contains(&c)) {
                return Err(invalid("unsupported member attributes"));
            }
            if word.contains('D') {
                dir = true;
                typed = true;
            }
        }
    }
    Ok((dir, typed))
}
