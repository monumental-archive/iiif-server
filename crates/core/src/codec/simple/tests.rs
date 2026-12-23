// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The advice a master that is decoded whole carries.

#![expect(
    clippy::missing_panics_doc,
    reason = "a test's panic is its failure signal"
)]

use super::*;

#[test]
fn only_a_large_master_is_advised_to_become_a_pyramid() {
    let advice = "untiled 4000001\u{d7}1 master decodes whole on every request; convert to a \
        pyramidal format for fast deep zoom: vips tiffsave in out.tif --tile --pyramid \
        --compression jpeg";
    for (width, expected) in [
        (4_000_001, vec![advice.to_owned()]),
        // Four million pixels exactly are not yet large.
        (4_000_000, vec![]),
    ] {
        let raster = Raster::zeroed(width, 1, Layout::Gray8).expect("the raster fits memory");
        assert_eq!(SimpleMaster { raster }.advisories(), expected, "{width}×1");
    }
}
