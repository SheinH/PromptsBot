pub const MAX_PROMPT_CHARS: usize = 20_000;
pub const MAX_ATTACHMENT_BYTES: usize = 256 * 1024; // 256 KiB safety bound before UTF-8 decode

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptStatus {
    Ready,
    Error,
}

#[derive(Debug, Clone)]
pub struct PromptItem {
    pub message_id: u64,
    pub sender: String,
    pub content: String,
    pub timestamp_unix: i64,
    pub copied: bool,
    pub dismissed: bool,
    pub status: PromptStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SanitizeResult {
    Ok(String),
    TooLong,
    Empty,
}

/// Sanitize untrusted prompt text according to the Prompts Relay security spec:
/// - Strip UTF-8 BOM if present
/// - Normalize CRLF and lone CR to LF
/// - Remove embedded nulls, control characters (except `\n` and `\t`),
///   invisible formatting chars, and bidirectional override characters
/// - Preserve ordinary Unicode, indentation, and line breaks
/// - Enforce the 20,000 Unicode character limit without silent truncation
pub fn sanitize_prompt(raw: &str) -> SanitizeResult {
    let trimmed_bom = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);

    let mut out = String::with_capacity(trimmed_bom.len());
    let mut chars = trimmed_bom.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            out.push('\n');
            continue;
        }
        if c == '\n' || c == '\t' {
            out.push(c);
            continue;
        }
        if is_disallowed_char(c) {
            continue;
        }
        out.push(c);
    }

    if out.trim().is_empty() {
        return SanitizeResult::Empty;
    }

    if out.chars().count() > MAX_PROMPT_CHARS {
        return SanitizeResult::TooLong;
    }

    SanitizeResult::Ok(out)
}

fn is_disallowed_char(c: char) -> bool {
    let u = c as u32;
    // C0/C1 control chars (except \n and \t handled by caller) and DEL
    if u < 0x20 || (0x7F..=0x9F).contains(&u) {
        return true;
    }
    // Invisible formatting & bidirectional override characters
    matches!(
        u,
        0x00AD              // Soft hyphen
        | 0x061C            // Arabic letter mark
        | 0x180E            // Mongolian vowel separator
        | 0x200B..=0x200F   // ZWSP, ZWNJ, ZWJ, LRM, RLM
        | 0x202A..=0x202E   // LRE, RLE, PDF, LRO, RLO
        | 0x2060..=0x2064   // Word joiner & invisible math ops
        | 0x2066..=0x206F   // LRI, RLI, FSI, PDI, deprecated format chars
        | 0xFEFF            // BOM / ZWNBSP
        | 0xFFF9..=0xFFFB   // Interlinear annotation controls
    )
}

/// Format a prompt item's short preview for collapsed card display.
pub fn preview_text(content: &str, max_lines: usize, max_chars: usize) -> (String, bool) {
    let mut lines = content.split('\n');
    let mut result = String::new();
    let mut truncated = false;
    let mut char_count = 0usize;

    for idx in 0..max_lines {
        match lines.next() {
            Some(line) => {
                if idx > 0 {
                    result.push('\n');
                    char_count += 1;
                }
                for ch in line.chars() {
                    if char_count >= max_chars {
                        truncated = true;
                        break;
                    }
                    result.push(ch);
                    char_count += 1;
                }
                if truncated {
                    break;
                }
            }
            None => return (result, false),
        }
    }

    if !truncated && lines.next().is_some() {
        truncated = true;
    }
    if truncated {
        result.push('…');
    }
    (result, truncated)
}

/// Combine optional message body and `.txt` attachment bodies separated by blank lines.
pub fn combine_parts(message_text: &str, attachments: &[String]) -> String {
    let mut parts = Vec::new();
    if !message_text.trim().is_empty() {
        parts.push(message_text.to_string());
    }
    for att in attachments {
        if !att.trim().is_empty() {
            parts.push(att.to_string());
        }
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_bom_controls_and_bidi() {
        let raw = "\u{FEFF}Hello\u{202E}\x00\x07\r\n\tWorld\u{200B}!";
        assert_eq!(sanitize_prompt(raw), SanitizeResult::Ok("Hello\n\tWorld!".into()));
    }

    #[test]
    fn rejects_over_limit() {
        let long = "a".repeat(MAX_PROMPT_CHARS + 1);
        assert_eq!(sanitize_prompt(&long), SanitizeResult::TooLong);
    }

    #[test]
    fn rejects_empty_after_sanitization() {
        assert_eq!(sanitize_prompt("\u{200B}\r\n   \t"), SanitizeResult::Empty);
    }

    #[test]
    fn preview_truncates_multiline() {
        let (p, trunc) = preview_text("l1\nl2\nl3\nl4\nl5", 3, 200);
        assert!(trunc);
        assert_eq!(p, "l1\nl2\nl3…");
    }

    #[test]
    fn preserves_unicode_and_indentation() {
        let raw = "fn main() {\n    println!(\"café ✅\");\n}";
        assert_eq!(sanitize_prompt(raw), SanitizeResult::Ok(raw.into()));
    }
}
