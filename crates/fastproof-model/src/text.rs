//! Names as people see them.

/// Bidirectional and invisible format characters: they can reorder or hide text.
pub fn is_format_control(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{061c}' | '\u{feff}')
}

/// Characters that reorder the text after them (embeddings, overrides and isolates). The plain
/// marks and joiners of right-to-left and Indic scripts are not among them.
fn reorders(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// A file name on one line: no control characters, line separators or format characters.
pub fn clean_file_label(s: &str) -> String {
    if !s
        .chars()
        .any(|c| is_line_or_control(c) || is_format_control(c))
    {
        return s.to_string();
    }
    s.chars()
        .filter(|c| !is_line_or_control(*c) && !is_format_control(*c))
        .collect::<String>()
        .trim()
        .to_string()
}

/// A title on one line: control characters and line separators become spaces, characters that
/// reorder the text are left out.
pub fn clean_title(s: &str) -> String {
    if !s.chars().any(|c| is_line_or_control(c) || reorders(c)) {
        return s.to_string();
    }
    s.chars()
        .filter(|c| !reorders(*c))
        .map(|c| if is_line_or_control(c) { ' ' } else { c })
        .collect()
}

fn is_line_or_control(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_labels_have_one_line_and_one_direction() {
        assert_eq!(clean_file_label("report.png"), "report.png");
        assert_eq!(
            clean_file_label("weird\u{202e}gnp.exe\r\nx\u{2028}y\u{feff}"),
            "weirdgnp.exexy"
        );
        assert_eq!(clean_file_label("\u{202e}\n"), "");
        assert_eq!(clean_file_label("звіт \u{5d0}.txt"), "звіт \u{5d0}.txt");
    }

    #[test]
    fn titles_keep_scripts_and_lose_overrides() {
        assert_eq!(clean_title("a\nb\u{202e}c\u{2066}d"), "a bcd");
        let joined = "\u{1f468}\u{200d}\u{1f4bb} \u{5d0}\u{200f}!";
        assert_eq!(clean_title(joined), joined);
    }
}
