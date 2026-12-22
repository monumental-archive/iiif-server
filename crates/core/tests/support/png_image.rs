// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Decoding the PNG a request answers with.

use std::io::{BufRead, Seek};

use png::{Decoder, DecodingError, OutputInfo};

/// Decode a PNG's one frame: what it is, and its samples.
///
/// # Errors
///
/// The bytes are not a PNG the decoder accepts.
pub(crate) fn decode_png(
    encoded: impl BufRead + Seek,
) -> Result<(OutputInfo, Vec<u8>), DecodingError> {
    let mut reader = Decoder::new(encoded).read_info()?;
    let size = reader
        .output_buffer_size()
        .ok_or(DecodingError::LimitsExceeded)?;
    let mut samples = vec![0; size];
    let info = reader.next_frame(&mut samples)?;
    samples.truncate(info.buffer_size());
    Ok((info, samples))
}
