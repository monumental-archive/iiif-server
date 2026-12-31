// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Pure library for the IIIF Image API engine: URL grammar, identifier
//! rules, the source-read seam, info.json, and the image pipeline.
//!
//! The grammar layer does no I/O. Nothing in this crate touches the network
//! or filesystem; a master is whatever reads and seeks (see [`source`]).
//!
//! A request path is parsed, then evaluated against the image's size and the
//! server's limits; the resulting plan carries the request's canonical path:
//!
//! ```
//! use core::num::NonZero;
//!
//! use iiif_core::{eval::evaluate, grammar::ImageRequest, image::Layout, info::Limits};
//!
//! let edge = NonZero::new(8192).ok_or("a limit is not zero")?;
//! let area = NonZero::new(33_554_432).ok_or("a limit is not zero")?;
//! let width = NonZero::new(6000).ok_or("an image has pixels")?;
//! let height = NonZero::new(4000).ok_or("an image has pixels")?;
//! let request = ImageRequest::parse("full/300,/0/default.jpg")?;
//! let limits = Limits::new(edge, edge, area);
//! let plan = evaluate(&request, width, height, Layout::Rgb8, limits)?;
//! assert_eq!((plan.out_w.get(), plan.out_h.get()), (300, 200));
//! assert_eq!(plan.canonical_path(), "full/300,200/0/default.jpg");
//! # Ok::<(), Box<dyn core::error::Error>>(())
//! ```

#![doc(test(attr(deny(warnings))))]

pub mod codec;
pub mod colour;
pub mod encode;
pub mod eval;
pub mod grammar;
pub mod ident;
pub mod image;
pub mod info;
pub mod pipeline;
pub mod source;
pub mod v2;
