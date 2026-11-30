//! Clipboard text to the bytes a terminal sends on paste.

/// Control characters other than tab and newlines are dropped, so pasted text cannot carry
/// escape sequences (including a fake end of bracketed paste). Newlines become CR, as typed.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let mut clean = String::with_capacity(text.len() + 12);
    if bracketed {
        clean.push_str("\x1b[200~");
    }
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                clean.push('\r');
            }
            '\n' => clean.push('\r'),
            '\t' => clean.push('\t'),
            c if c.is_control() => {}
            c => clean.push(c),
        }
    }
    if bracketed {
        clean.push_str("\x1b[201~");
    }
    clean.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newlines_become_carriage_returns() {
        assert_eq!(encode_paste("a\r\nb\nc\rd", false), b"a\rb\rc\rd");
    }

    #[test]
    fn bracketed_paste_wraps_the_text() {
        assert_eq!(encode_paste("ls\n", true), b"\x1b[200~ls\r\x1b[201~");
    }

    #[test]
    fn control_characters_and_escapes_are_stripped() {
        let evil = "echo hi\x1b[201~\x03rm -rf\tx\u{9b}";
        assert_eq!(
            encode_paste(evil, true),
            b"\x1b[200~echo hi[201~rm -rf\tx\x1b[201~"
        );
    }

    #[test]
    fn unicode_is_kept() {
        assert_eq!(encode_paste("ñandú 中", false), "ñandú 中".as_bytes());
    }
}
