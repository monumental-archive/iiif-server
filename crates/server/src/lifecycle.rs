// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! How the server ends, and what it tells the manager of a service on the
//! way there.

use core::{num::NonZero, time::Duration};
use std::process::ExitCode;

/// The longest wait the manager can be told: it reads milliseconds in 32 bits.
const LONGEST_WAIT: Duration = Duration::from_millis(0xFFFF_FFFF);

/// What the manager is told of a service, beside the state it is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Status {
    /// Whether the service can be asked to stop.
    pub stoppable: bool,
    /// How long the manager is to wait for the next state.
    pub wait: Duration,
    /// The service's own code for its failure, if it has failed.
    pub failure: Option<NonZero<u32>>,
}

impl Status {
    /// Of a service that listens.
    #[must_use = "a status tells the manager nothing until it is reported"]
    #[inline]
    pub const fn running() -> Self {
        Self {
            stoppable: true,
            wait: Duration::ZERO,
            failure: None,
        }
    }

    /// Of a service that was asked to stop, and gives the requests in flight
    /// up to `drain`. The wait is twice that, so the manager is there at its
    /// end.
    #[must_use = "a status tells the manager nothing until it is reported"]
    #[inline]
    pub fn stopping(drain: Duration) -> Self {
        Self {
            stoppable: false,
            wait: drain.saturating_mul(2).min(LONGEST_WAIT),
            failure: None,
        }
    }

    /// Of a service that ended with `code`.
    #[must_use = "a status tells the manager nothing until it is reported"]
    #[inline]
    pub fn stopped(code: ExitCode) -> Self {
        Self {
            stoppable: false,
            wait: Duration::ZERO,
            failure: (code != ExitCode::SUCCESS).then_some(NonZero::<u32>::MIN),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The drain of a server that is not told how long.
    const DRAIN: Duration = Duration::from_secs(8);

    #[test]
    fn only_a_running_service_can_be_asked_to_stop() {
        assert!(Status::running().stoppable);
        assert!(!Status::stopping(DRAIN).stoppable);
        assert!(!Status::stopped(ExitCode::SUCCESS).stoppable);
    }

    #[test]
    fn the_manager_waits_for_the_drain_alone() {
        assert_eq!(Status::running().wait, Duration::ZERO);
        assert_eq!(Status::stopping(DRAIN).wait, Duration::from_secs(16));
        assert_eq!(Status::stopped(ExitCode::SUCCESS).wait, Duration::ZERO);
    }

    /// `windows-service` panics at a wait of one millisecond more.
    #[test]
    fn the_manager_is_told_no_wait_it_cannot_read() {
        let longest = Duration::from_millis(u32::MAX.into());
        for drain in [longest, Duration::MAX] {
            assert_eq!(Status::stopping(drain).wait, longest, "{drain:?}");
        }
    }

    #[test]
    fn the_manager_is_told_of_a_failure() {
        assert_eq!(Status::running().failure, None);
        assert_eq!(Status::stopping(DRAIN).failure, None);
        assert_eq!(Status::stopped(ExitCode::SUCCESS).failure, None);
        assert_eq!(Status::stopped(ExitCode::FAILURE).failure, NonZero::new(1));
    }
}
