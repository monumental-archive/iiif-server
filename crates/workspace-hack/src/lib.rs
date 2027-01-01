// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! No code: what this crate is for is its `Cargo.toml`, which names each
//! outside package the workspace uses with the features all its members ask
//! for together. Every member has it as a development dependency, so the
//! tests of one member are built on the same packages as the tests of all.
