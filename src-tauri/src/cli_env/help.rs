//! The flag check (`docs/design.md`, section 6, "Flag check").
//!
//! The core runs each CLI with the `help_args` of its descriptor. Each flag
//! that the driver passes must be in the help text, except a flag that works
//! but is not in the help text (`undeclared_flags`, PRD 13).

/// The flags of `required` that `help_text` does not declare, without
/// `undeclared`, in the order of `required` and with no duplicate.
///
/// A flag is declared when it occurs as a whole word: the character before it
/// and the character after it are not a letter, a digit, `-` or `_`. Thus
/// `--foo-bar` does not declare `--foo`, and `--print` does not declare `-p`.
/// `--model=<name>` and `--model,` declare `--model`.
pub fn missing_flags(help_text: &str, required: &[&str], undeclared: &[&str]) -> Vec<String> {
    let mut missing: Vec<String> = Vec::new();
    for flag in required {
        if undeclared.contains(flag)
            || declares(help_text, flag)
            || missing.iter().any(|known| known == flag)
        {
            continue;
        }
        missing.push((*flag).to_owned());
    }
    missing
}

/// Tells if `flag` occurs in `text` as a whole word.
fn declares(text: &str, flag: &str) -> bool {
    if flag.is_empty() {
        return true;
    }
    text.match_indices(flag).any(|(at, _)| {
        let before = text.get(..at).and_then(|head| head.chars().next_back());
        let after = text
            .get(at + flag.len()..)
            .and_then(|tail| tail.chars().next());
        !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
    })
}

/// A character that can be part of a flag name.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELP: &str = "\
Usage: tool [options] [prompt]

Options:
  -p, --print                 Print the answer and exit
  --output-format <format>    The output format
  --model=<model>             The model
  --foo-bar                   A flag with a longer name
  --verbose,                  More output
  (--dry_run)                 A flag in parentheses
";

    #[test]
    fn a_declared_flag_is_not_missing() {
        assert!(
            missing_flags(
                HELP,
                &[
                    "-p",
                    "--print",
                    "--output-format",
                    "--model",
                    "--verbose",
                    "--dry_run"
                ],
                &[]
            )
            .is_empty()
        );
    }

    #[test]
    fn an_absent_flag_is_reported_in_order_and_one_time() {
        assert_eq!(
            missing_flags(HELP, &["--zeta", "--print", "--alpha", "--zeta"], &[]),
            ["--zeta", "--alpha"]
        );
    }

    #[test]
    fn an_undeclared_flag_is_not_reported() {
        assert_eq!(
            missing_flags(HELP, &["--hidden", "--absent"], &["--hidden"]),
            ["--absent"]
        );
    }

    #[test]
    fn a_longer_flag_does_not_declare_its_prefix() {
        assert_eq!(missing_flags(HELP, &["--foo"], &[]), ["--foo"]);
        assert_eq!(missing_flags(HELP, &["--output"], &[]), ["--output"]);
        assert_eq!(missing_flags(HELP, &["--mod"], &[]), ["--mod"]);
        // `-p` is in `--print` and in `-p,`. Only the second counts.
        assert!(missing_flags(HELP, &["-p"], &[]).is_empty());
        assert_eq!(missing_flags("  --print  ", &["-p"], &[]), ["-p"]);
        // `bar` in `--foo-bar` is not the flag `-bar`.
        assert_eq!(missing_flags(HELP, &["-bar"], &[]), ["-bar"]);
    }

    #[test]
    fn an_empty_help_text_declares_no_flag() {
        assert_eq!(missing_flags("", &["--print"], &[]), ["--print"]);
        assert!(missing_flags("", &[], &[]).is_empty());
    }
}
