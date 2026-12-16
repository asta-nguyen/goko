//! One check per line, with double quotes grouping a word. No shell evaluation.

use protocol::team::TeamCheck;

pub(super) const CHECK_LINES: usize = 5;

pub(super) fn command_line(checks: &[TeamCheck]) -> String {
    checks
        .iter()
        .map(|check| {
            std::iter::once(check.program.as_str())
                .chain(check.args.iter().map(String::as_str))
                .map(quote_word)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn quote_word(word: &str) -> String {
    if word.is_empty() || word.chars().any(|ch| ch.is_whitespace() || ch == '"') {
        format!("\"{}\"", word.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        word.to_owned()
    }
}

pub(super) fn parse_command_line(text: &str) -> Result<Vec<TeamCheck>, String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.is_empty() {
        return Err("Enter a test command".into());
    }
    if lines.len() > CHECK_LINES {
        return Err("Use at most 5 checks".into());
    }
    lines.into_iter().map(parse_line).collect()
}

fn parse_line(line: &str) -> Result<TeamCheck, String> {
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quoted = false;
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if quoted => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                started = true;
            }
            ch if ch.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            ch => {
                current.push(ch);
                started = true;
            }
        }
    }
    if quoted {
        return Err("Close the quote in the test command".into());
    }
    if started {
        words.push(current);
    }
    let mut words = words.into_iter();
    let Some(program) = words.next().filter(|word| !word.trim().is_empty()) else {
        return Err("Enter a test command".into());
    };
    Ok(TeamCheck {
        program,
        args: words.collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bots_team_check_commands_preserve_remembered_arguments() {
        let checks = vec![
            TeamCheck {
                program: "cargo".into(),
                args: vec!["test".into()],
            },
            TeamCheck {
                program: "tool".into(),
                args: vec!["a\\b c".into(), "".into(), "say \"hi\"".into()],
            },
        ];
        let expected = "cargo test\ntool \"a\\\\b c\" \"\" \"say \\\"hi\\\"\"";
        assert_eq!(command_line(&checks), expected);
        assert_eq!(parse_command_line(expected).unwrap(), checks);
        assert!(parse_command_line("\"\"").is_err());
        assert!(parse_command_line("a\nb\nc\nd\ne\nf").is_err());
    }
}
