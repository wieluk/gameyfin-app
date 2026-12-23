//! Splits typed arguments into an argv. Not a shell: no expansion, globbing or operators.

/// The arguments so far. `current` is `Some` once one starts, so an explicit `""` survives.
#[derive(Default)]
struct Splitter {
    done: Vec<String>,
    current: Option<String>,
}

impl Splitter {
    fn current(&mut self) -> &mut String {
        self.current.get_or_insert_default()
    }

    fn end_argument(&mut self) {
        self.done.extend(self.current.take());
    }

    fn finish(mut self) -> Vec<String> {
        self.end_argument();
        self.done
    }
}

/// Unlike POSIX, a backslash in double quotes is literal, so pasted Windows paths survive.
pub fn split(input: &str) -> Vec<String> {
    let mut out = Splitter::default();
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\\' if quote.is_none() => {
                if let Some(next) = chars.next() {
                    out.current().push(next);
                }
            }
            // Any other character after it makes it a Windows path separator, not an escape.
            '\\' if quote == Some('"') => {
                let escaped = chars.next_if(|next| matches!(next, '"' | '\\'));
                out.current().push(escaped.unwrap_or('\\'));
            }
            '"' | '\'' if quote.is_none() => {
                quote = Some(c);
                out.current();
            }
            c if Some(c) == quote => quote = None,
            c if c.is_whitespace() && quote.is_none() => out.end_argument(),
            c => out.current().push(c),
        }
    }
    out.finish()
}

/// Splits like Windows does: a backslash is literal unless it leads up to a double quote.
pub fn split_windows(input: &str) -> Vec<String> {
    let mut out = Splitter::default();
    let mut quoted = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let mut run = 1;
                while chars.next_if_eq(&'\\').is_some() {
                    run += 1;
                }
                let before_quote = chars.peek() == Some(&'"');
                let literal = if before_quote { run / 2 } else { run };
                out.current().extend(std::iter::repeat_n('\\', literal));
                // An odd one escapes the quote, which otherwise opens or closes as usual.
                if before_quote && run % 2 == 1 {
                    out.current().extend(chars.next());
                }
            }
            // Doubled inside quotes, it is a quote of its own.
            '"' if quoted && chars.next_if_eq(&'"').is_some() => out.current().push('"'),
            '"' => {
                quoted = !quoted;
                out.current();
            }
            ' ' | '\t' if !quoted => out.end_argument(),
            c => out.current().push(c),
        }
    }
    out.finish()
}

/// Render an argument list back into an editable string; the inverse of [`split`].
pub fn join(arguments: &[String]) -> String {
    arguments
        .iter()
        .map(|argument| {
            if argument.is_empty() {
                "\"\"".to_string()
            } else if argument.contains(|c: char| c.is_whitespace() || "\"'\\".contains(c)) {
                let escaped = argument.replace('\\', r"\\").replace('"', "\\\"");
                format!("\"{escaped}\"")
            } else {
                argument.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_on_whitespace() {
        assert_eq!(split("-windowed -dx11"), vec!["-windowed", "-dx11"]);
        assert_eq!(split("  -a   -b  "), vec!["-a", "-b"]);
        assert_eq!(split(""), Vec::<String>::new());
        assert_eq!(split("   "), Vec::<String>::new());
    }

    #[test]
    fn quotes_group_a_path_with_spaces() {
        assert_eq!(
            split(r#"/DIR="C:\Program Files\Thing""#),
            vec![r"/DIR=C:\Program Files\Thing"]
        );
        assert_eq!(split("'one two' three"), vec!["one two", "three"]);
    }

    #[test]
    fn a_backslash_escapes_the_next_character_outside_quotes() {
        assert_eq!(split(r#"a\ b"#), vec!["a b"]);
    }

    #[test]
    fn a_windows_path_keeps_its_separators_inside_quotes() {
        // Unlike a shell: this is what people paste.
        assert_eq!(
            split(r#""C:\Program Files\Thing\setup.exe""#),
            vec![r"C:\Program Files\Thing\setup.exe"]
        );
        // A quote can still be escaped, which is the only thing that needs to be.
        assert_eq!(split(r#""say \"hi\"""#), vec![r#"say "hi""#]);
        // A doubled backslash is one literal separator, so a path may end in one.
        assert_eq!(split(r#""C:\Games\\""#), vec!["C:\\Games\\"]);
    }

    #[test]
    fn single_quotes_take_a_backslash_literally() {
        assert_eq!(split(r"'C:\Games\Thing'"), vec![r"C:\Games\Thing"]);
    }

    #[test]
    fn an_explicitly_empty_argument_survives() {
        // Some installers are given an empty value on purpose.
        assert_eq!(split(r#"-a "" -b"#), vec!["-a", "", "-b"]);
    }

    #[test]
    fn shell_syntax_is_not_interpreted() {
        assert_eq!(split("-a; rm -rf /"), vec!["-a;", "rm", "-rf", "/"]);
        assert_eq!(split("$HOME"), vec!["$HOME"]);
        assert_eq!(split("`id`"), vec!["`id`"]);
        assert_eq!(split("a && b"), vec!["a", "&&", "b"]);
        assert_eq!(split("*.exe"), vec!["*.exe"]);
        assert_eq!(split("a|b"), vec!["a|b"]);
    }

    #[test]
    fn an_unterminated_quote_still_yields_the_argument() {
        // Someone is mid-edit; refusing to parse would mean losing what they typed.
        assert_eq!(split(r#"-a "unfinished"#), vec!["-a", "unfinished"]);
    }

    #[test]
    fn a_windows_command_line_keeps_its_backslashes() {
        assert_eq!(
            split_windows(r#"-conf "..\my game.conf" -conf ..\single.conf  -c exit"#),
            vec![
                "-conf",
                r"..\my game.conf",
                "-conf",
                r"..\single.conf",
                "-c",
                "exit"
            ]
        );
        assert_eq!(
            split_windows(r#""C:\Games\\" "say \"hi\"" "a ""b""" "" it's"#),
            vec!["C:\\Games\\", r#"say "hi""#, r#"a "b""#, "", "it's"]
        );
        assert!(split_windows("  ").is_empty());
    }

    #[test]
    fn a_windows_command_line_can_be_shown_for_editing() {
        let arguments = split_windows(r#"-conf "..\my game.conf" -conf ..\single.conf"#);
        assert_eq!(split(&join(&arguments)), arguments);
    }

    #[test]
    fn joining_is_the_inverse_of_splitting() {
        for original in [
            "-windowed -dx11",
            r#"/DIR="C:\Program Files\Thing""#,
            r#"-a "" -b"#,
            "'one two' three",
            "\"no\u{a0}break\"",
        ] {
            let parts = split(original);
            assert_eq!(split(&join(&parts)), parts, "round trip of {original:?}");
        }
    }

    #[test]
    fn joining_quotes_only_what_needs_it() {
        assert_eq!(join(&["-a".into(), "-b".into()]), "-a -b");
        assert_eq!(join(&["one two".into()]), "\"one two\"");
        assert_eq!(join(&[String::new()]), "\"\"");
    }
}
