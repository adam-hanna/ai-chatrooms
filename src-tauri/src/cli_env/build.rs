//! The build of the agent environment (`docs/design.md`, section 6, "Build";
//! PRD 5, "Agent process environment", (a) and (c)).
//!
//! The order: take the probe result, remove the variables of the probe shell,
//! remove each route variable, set `SHELL` if it is absent. The removal comes
//! after the probe, because an rc file can export a key again. The variables
//! that select the login directory of a CLI are not route variables: they stay
//! (`docs/drivers.md`, "Variables to remove").

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::Path;

use super::AgentEnv;
use crate::process::platform;

/// The variables that belong to the probe shell itself. No agent gets them.
const SHELL_VARIABLES: &[&str] = &["_", "SHLVL", "PWD", "OLDPWD"];

/// Builds the environment of agent processes. `base` is the probe result, or
/// the environment of the app when the probe failed. `route_variables` holds
/// the route variables of each provider. `shell` is the shell of the probe:
/// it becomes `SHELL` when `base` has no `SHELL` (zsh does not set it).
///
/// On a system that ignores the case of a variable name (Windows), each name
/// first gets its normal form (`platform::normalize_env_name`), so that the
/// removal of a route variable finds each spelling of it.
pub fn build_agent_env(
    base: BTreeMap<OsString, OsString>,
    route_variables: &[&str],
    shell: Option<&Path>,
) -> AgentEnv {
    let mut base: BTreeMap<OsString, OsString> = base
        .into_iter()
        .map(|(name, value)| (platform::normalize_env_name(name), value))
        .collect();
    for name in SHELL_VARIABLES.iter().chain(route_variables) {
        base.remove(OsStr::new(name));
    }
    let has_shell = base
        .get(OsStr::new("SHELL"))
        .is_some_and(|value| !value.is_empty());
    if !has_shell && let Some(shell) = shell.filter(|shell| !shell.as_os_str().is_empty()) {
        base.insert("SHELL".into(), shell.as_os_str().to_owned());
    }
    AgentEnv::from_vars(base)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::cli_env::probe::tests::{RcHome, probe_ok, shells};
    use crate::drivers::DriverFactory;
    use crate::drivers::fake::FakeProvider;

    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<OsString, OsString> {
        pairs
            .iter()
            .map(|(name, value)| (OsString::from(name), OsString::from(value)))
            .collect()
    }

    fn names(env: &AgentEnv) -> Vec<String> {
        env.iter()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect()
    }

    /// The two lists of `docs/drivers.md`, "Variables to remove": the names
    /// to remove, and the names to keep ("Do not remove"). The test reads
    /// them from the document, so that this module names no provider.
    fn variables_of_the_drivers_document() -> (Vec<String>, Vec<String>) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../docs/drivers.md");
        let text = std::fs::read_to_string(path).unwrap();
        let section = text
            .split("##### Variables to remove")
            .nth(1)
            .expect("docs/drivers.md has the section \"Variables to remove\"");
        let (mut remove, mut keep) = (Vec::new(), Vec::new());
        for row in section
            .lines()
            .skip_while(|line| !line.starts_with('|'))
            .take_while(|line| line.starts_with('|'))
            .skip(2)
        {
            let cells: Vec<&str> = row.split('|').collect();
            let names = cells[1].split('`').skip(1).step_by(2).map(str::to_owned);
            if cells[3].contains("Do not remove") {
                keep.extend(names);
            } else {
                remove.extend(names);
            }
        }
        (remove, keep)
    }

    #[test]
    fn build_removes_the_shell_variables_and_each_route_variable() {
        let base = vars(&[
            ("_", "/usr/bin/env"),
            ("SHLVL", "2"),
            ("PWD", "/tmp"),
            ("OLDPWD", "/"),
            ("ROUTE_KEY", "sk-INVALID-test"),
            ("OTHER_ROUTE", "x"),
            ("PATH", "/usr/bin"),
            ("SHELL", "/bin/sh"),
        ]);
        let env = build_agent_env(base, &["ROUTE_KEY", "OTHER_ROUTE", "ABSENT"], None);
        assert_eq!(names(&env), ["PATH", "SHELL"]);
        assert_eq!(env.get("SHELL"), Some(OsStr::new("/bin/sh")));
    }

    #[test]
    fn build_keeps_each_variable_that_selects_a_login_directory() {
        let (remove, keep) = variables_of_the_drivers_document();
        assert!(remove.len() >= 10, "{remove:?}");
        assert_eq!(keep.len(), 2, "{keep:?}");
        let mut base = vars(&[("PATH", "/usr/bin")]);
        for name in remove.iter().chain(&keep) {
            base.insert(name.into(), "/some/value".into());
        }
        let routes: Vec<&str> = remove.iter().map(String::as_str).collect();
        let env = build_agent_env(base, &routes, None);
        let mut expected: Vec<&str> = keep.iter().map(String::as_str).collect();
        expected.push("PATH");
        expected.sort_unstable();
        assert_eq!(names(&env), expected);
    }

    #[test]
    fn build_sets_shell_only_when_it_is_absent() {
        let shell = Path::new("/bin/zsh");
        let absent = build_agent_env(vars(&[("PATH", "/usr/bin")]), &[], Some(shell));
        assert_eq!(absent.get("SHELL"), Some(OsStr::new("/bin/zsh")));
        let empty = build_agent_env(vars(&[("SHELL", "")]), &[], Some(shell));
        assert_eq!(empty.get("SHELL"), Some(OsStr::new("/bin/zsh")));
        let present = build_agent_env(vars(&[("SHELL", "/bin/bash")]), &[], Some(shell));
        assert_eq!(present.get("SHELL"), Some(OsStr::new("/bin/bash")));
        let unknown = build_agent_env(vars(&[("PATH", "/usr/bin")]), &[], None);
        assert_eq!(unknown.get("SHELL"), None);
    }

    #[tokio::test]
    async fn a_key_that_an_rc_file_exports_does_not_reach_the_agent_environment() {
        if !platform::HAS_LOGIN_SHELL {
            eprintln!("skipped: Windows has no login shell");
            return;
        }
        let (provider, _control) = FakeProvider::new("fake");
        let routes = provider.descriptor().route_variables;
        assert!(!routes.is_empty());
        let mut body = String::new();
        for name in routes {
            body.push_str(&format!("export {name}=sk-INVALID-test\n"));
        }
        body.push_str("export AICHATROOMS_KEPT=1\n");
        let home = RcHome::new(&body);
        for shell in shells() {
            let options = home.options(Some(&shell), Duration::from_secs(10));
            let (base, report) = probe_ok(&options).await;
            for name in routes {
                assert!(base.contains_key(OsStr::new(name)), "{shell:?}: {name}");
            }
            let env = build_agent_env(base, routes, Some(&report.shell));
            for name in routes.iter().chain(SHELL_VARIABLES) {
                assert_eq!(env.get(name), None, "{shell:?}: {name}");
            }
            assert_eq!(env.get("AICHATROOMS_KEPT"), Some(OsStr::new("1")));
            assert!(env.get("PATH").is_some());
            assert!(env.get("SHELL").is_some(), "{shell:?}");
        }
    }
}
