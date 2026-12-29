//! The group filter of the live tests (#275, #285): a variable with a comma
//! list of group names selects the groups of a run.
//!
//! Rules:
//!
//! - Only an absent variable means each group.
//! - A value that is not Unicode text, a value with no name (an empty
//!   variable of a script) and an unknown name are errors. The test reads
//!   the variable before it starts a process, so an error starts none.
//! - The groups run in the order of the list of the test, not in the order
//!   of the variable. A name matches only exactly (case matters).

use std::ffi::OsStr;

/// The groups of a run, in the order of `known`, from the value of the
/// variable `var` (`value` is `std::env::var_os(var)`). An absent variable
/// means each group.
pub fn chosen<'a>(
    var: &str,
    value: Option<&OsStr>,
    known: &[&'a str],
) -> Result<Vec<&'a str>, String> {
    chosen_with(var, value, known, "to run each group")
}

/// As [`chosen`], for a test whose absent variable runs another choice (for
/// example the default groups of `live_m4`). `absent` says what an absent
/// variable does, for the error texts ("to run the default groups"). The
/// caller handles an absent variable itself: here it gives each group.
pub fn chosen_with<'a>(
    var: &str,
    value: Option<&OsStr>,
    known: &[&'a str],
    absent: &str,
) -> Result<Vec<&'a str>, String> {
    let Some(value) = value else {
        return Ok(known.to_vec());
    };
    let Some(value) = value.to_str() else {
        return Err(format!(
            "{var} is not Unicode text; remove it {absent}, or give a comma list of {known:?}"
        ));
    };
    let names: Vec<&str> = value
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    if names.is_empty() {
        return Err(format!(
            "{var} is set but names no group; remove it {absent}"
        ));
    }
    if let Some(unknown) = names.iter().find(|name| !known.contains(name)) {
        return Err(format!(
            "{var} names the unknown group {unknown:?}; the groups are {known:?}"
        ));
    }
    Ok(known
        .iter()
        .copied()
        .filter(|group| names.contains(group))
        .collect())
}
