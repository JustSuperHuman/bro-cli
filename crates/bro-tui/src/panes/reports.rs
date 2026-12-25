//! What a terminal says to its program on its own: where the cursor is, that it gained focus, what it is. A phone
//! or a browser showing a session answers the program's queries too, and those bytes arrive like typed keys.

/// Whether `bytes` is made of nothing but such reports. Anything a key could have sent counts as typed.
pub(super) fn only_reports(bytes: &[u8]) -> bool {
    let mut rest = bytes;
    while !rest.is_empty() {
        match report(rest) {
            Some(len) => rest = &rest[len..],
            None => return false,
        }
    }
    !bytes.is_empty()
}

/// The length of the report `bytes` starts with.
fn report(bytes: &[u8]) -> Option<usize> {
    match bytes.strip_prefix(b"\x1b")? {
        [b'[', rest @ ..] => {
            let end = rest.iter().position(|b| (0x40..=0x7e).contains(b))?;
            let params = &rest[..end];
            let private = matches!(params.first(), Some(b'?' | b'>'));
            let numbers = params.split(|b| *b == b';').count();
            let known = match rest[end] {
                b'I' | b'O' => params.is_empty(),
                // a cursor position ("1;2R" is also Shift+F3, which no agent gives a meaning)
                b'R' => private || numbers == 2,
                b'c' | b'u' | b'y' => private,
                b'n' => !params.is_empty(),
                b't' => numbers == 3,
                _ => false,
            };
            known.then_some(end + 3)
        }
        // DCS and OSC answers run to their terminator
        [b'P' | b']', rest @ ..] => {
            let bell = rest.iter().position(|b| *b == 7).map(|i| i + 1);
            let st = rest.windows(2).position(|w| w == b"\x1b\\").map(|i| i + 2);
            let end = match (bell, st) { (Some(a), Some(b)) => a.min(b), (a, b) => a.or(b)? };
            Some(end + 2)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::only_reports;

    #[test]
    fn a_terminals_answers_are_reports_and_keys_are_not() {
        for said in [
            "\x1b[I", "\x1b[O", "\x1b[12;40R", "\x1b[?62;22c", "\x1b[>0;276;0c", "\x1b[?0u", "\x1b[?2026;2$y", "\x1b[?997;1n", "\x1b[0n",
            "\x1b[8;24;80t", "\x1bP>|ghostty 1.0\x1b\\", "\x1b]11;rgb:1212/1313/1414\x07", "\x1b]11;rgb:1212/1313/1414\x1b\\\x1b[?62c\x1b[1;1R",
        ] {
            assert!(only_reports(said.as_bytes()), "{said:?}");
        }
        for typed in ["", "a", "\r", "\x1b", "\x1b[A", "\x1b[B", "\x1bOA", "\x1b[Z", "\x1b[97;5u", "\x1b[1;3A", "\x1b[200~hi\x1b[201~", "\x1b[I\r", "\x1b[3~", "\x1b[12;40", "\x1b]11;never ends"] {
            assert!(!only_reports(typed.as_bytes()), "{typed:?}");
        }
    }
}
