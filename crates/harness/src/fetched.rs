// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! A file of another project's that is not in this repository, held to the
//! SHA-256 that this repository names it by.

use std::process::Command;

use sha2::{Digest as _, Sha256};

use crate::{Run, bytes};

/// The file at `address`, whose hash is `sha256` in lowercase hexadecimal.
///
/// # Errors
///
/// It cannot be fetched, or it is another file. Each names the address.
#[inline]
pub fn fetch(run: Run<'_>, address: &str, sha256: &str) -> Result<Vec<u8>, String> {
    let file = bytes(
        run,
        Command::new("curl")
            .args(["--silent", "--show-error", "--fail", "--location"])
            .args(["--retry", "3", "--max-time", "300"])
            .arg(address),
    )
    .map_err(|failure| format!("{address}: {failure}"))?;
    held(file, address, sha256)
}

/// The `file` that is at `address`, whose hash is `sha256` in lowercase
/// hexadecimal: one that is in this repository is held to it by this alone.
///
/// # Errors
///
/// It is another file. The address is named.
#[inline]
pub fn held(file: Vec<u8>, address: &str, sha256: &str) -> Result<Vec<u8>, String> {
    let found: String = Sha256::digest(&file)
        .iter()
        .flat_map(|byte| [byte >> 4_u32, byte & 0x0F])
        .filter_map(|digit| char::from_digit(digit.into(), 16))
        .collect();
    if found == sha256 {
        Ok(file)
    } else {
        Err(format!(
            "{address}: its SHA-256 is {found}, expected {sha256}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{failed, failure_of, line, printed};

    /// Where the file of these tests is said to be.
    const ADDRESS: &str = "https://example.org/a-file";

    /// The SHA-256 of `abc` (FIPS 180-4's own example).
    const OF_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn the_file_of_that_hash_is_given() {
        let run = |asked: &mut Command| {
            assert_eq!(
                line(asked),
                format!(
                    "curl --silent --show-error --fail --location --retry 3 --max-time 300 \
                     {ADDRESS}"
                )
            );
            Ok(printed("abc"))
        };
        assert_eq!(fetch(&run, ADDRESS, OF_ABC), Ok(b"abc".to_vec()));
    }

    #[test]
    fn another_file_is_refused() {
        let wanted = OF_ABC.replace('b', "0");
        assert_eq!(
            fetch(&|_| Ok(printed("abc")), ADDRESS, &wanted),
            Err(format!(
                "{ADDRESS}: its SHA-256 is {OF_ABC}, expected {wanted}"
            ))
        );
    }

    #[test]
    fn a_failure_names_the_address() {
        let words = "curl: (22) The requested URL returned error: 503";
        assert_eq!(
            fetch(&|_| Ok(failed(words)), ADDRESS, OF_ABC),
            Err(format!("{ADDRESS}: {}", failure_of("curl", words)))
        );
    }
}
