// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The body of an answer as a connection is given it.

use core::{
    convert::Infallible,
    pin::Pin,
    task::{Context, Poll},
};

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};

/// The most bytes of an answer handed to the connection at once.
const PART: usize = 64 * 1024;

/// The bytes of an answer, handed over a part at a time.
///
/// A client that does not read is known by a write that waits, and one write
/// of a whole answer may never wait: Windows takes it all and calls it sent.
#[derive(Debug)]
pub struct InParts(Bytes);

impl InParts {
    /// The body that is `whole`.
    #[must_use = "a body sends nothing until an answer that holds it is served"]
    #[inline]
    pub const fn new(whole: Bytes) -> Self {
        Self(whole)
    }
}

impl Body for InParts {
    type Data = Bytes;
    type Error = Infallible;

    /// The next part, which shares the memory of the whole.
    #[inline]
    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        let length = self.0.len().min(PART);
        let part = self.0.split_to(length);
        Poll::Ready((!part.is_empty()).then(|| Ok(Frame::data(part))))
    }

    #[inline]
    fn is_end_stream(&self) -> bool {
        self.0.is_empty()
    }

    /// Exact, so that hyper states the length of the answer.
    #[inline]
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(u64::try_from(self.0.len()).unwrap_or(u64::MAX))
    }
}

#[cfg(test)]
mod tests {
    use core::task::Waker;

    use super::*;

    /// The next part of `body`, if there is one.
    fn next(body: &mut InParts) -> Option<Bytes> {
        match Pin::new(body).poll_frame(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(Some(Ok(frame))) => frame.into_data().ok(),
            Poll::Ready(None) | Poll::Pending => None,
        }
    }

    #[test]
    fn a_body_in_parts_is_its_answer() {
        let whole: Bytes = (0..=u8::MAX).cycle().take(200_000).collect();
        let mut body = InParts::new(whole.clone());
        let mut joined = Vec::new();
        let most = 64 * 1024;
        for (length, left) in [(most, 134_464), (most, 68_928), (most, 3392), (3392, 0)] {
            assert!(!body.is_end_stream(), "{left}");
            let part = next(&mut body).expect("there is more");
            assert_eq!(part.len(), length);
            // No copy of the answer is made.
            assert_eq!(part.as_ptr(), whole.slice(joined.len()..).as_ptr());
            joined.extend(part);
            assert_eq!(body.size_hint().exact(), Some(left));
        }
        assert_eq!(joined, whole);
        assert!(body.is_end_stream());
        assert_eq!(next(&mut body), None);
    }

    #[test]
    fn the_length_is_known_before_the_first_part() {
        let body = InParts::new(Bytes::from_static(b"ok\n"));
        assert_eq!(body.size_hint().exact(), Some(3));
    }

    #[test]
    fn an_empty_answer_has_no_part() {
        let mut body = InParts::new(Bytes::new());
        assert!(body.is_end_stream());
        assert_eq!(body.size_hint().exact(), Some(0));
        assert_eq!(next(&mut body), None);
    }
}
