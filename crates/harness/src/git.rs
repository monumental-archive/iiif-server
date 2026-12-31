// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The `git` commands of this crate, each of the repository it is given.
//!
//! git obeys the variables that name a repository over the directory of
//! `-C`, and it sets some of them for a hook that it runs. A command that
//! inherits them from a hook reads and writes the repository of the hook.

use std::{path::Path, process::Command};

/// The variables that tell git which repository to use and how to read it,
/// as `git rev-parse --local-env-vars` prints them.
const REPOSITORY_VARIABLES: [&str; 15] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

/// A `git` command in `directory`, which no variable of this process leads
/// to another repository.
pub(crate) fn command(directory: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("-C").arg(directory);
    for name in REPOSITORY_VARIABLES {
        git.env_remove(name);
    }
    git
}

#[cfg(test)]
mod tests {
    use std::{collections::HashSet, ffi::OsStr};

    use super::*;
    use crate::{output, repository, value};

    #[test]
    fn every_repository_variable_is_removed() {
        let directory = Path::new("a directory");
        let git = command(directory);
        assert_eq!(git.get_program(), "git");
        assert_eq!(
            git.get_args().collect::<Vec<_>>(),
            [OsStr::new("-C"), directory.as_os_str()]
        );
        assert_eq!(
            git.get_envs().collect::<HashSet<_>>(),
            REPOSITORY_VARIABLES
                .iter()
                .map(|name| (OsStr::new(name), None))
                .collect()
        );
    }

    #[test]
    fn the_names_are_gits_own() {
        let names = value(
            &output,
            command(&repository("")).args(["rev-parse", "--local-env-vars"]),
        )
        .expect("git lists them");
        assert_eq!(names.lines().collect::<Vec<_>>(), REPOSITORY_VARIABLES);
    }
}
