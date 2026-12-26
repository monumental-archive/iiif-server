// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! How the server ends, and what it tells the manager of a service on the
//! way there.

use core::{num::NonZero, time::Duration};
use std::process::ExitCode;

/// Ceiling on draining in-flight connections at shutdown.
///
/// Keep-alive means a
/// polite client can otherwise hold a connection open indefinitely, so the
/// drain cannot be unbounded; Docker's default stop timeout is 10s and
/// Kubernetes' default grace period 30s, so this expires first and the exit
/// stays ours rather than becoming a SIGKILL.
pub const DRAIN_TIMEOUT: Duration = Duration::from_secs(8);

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
    #[must_use]
    #[inline]
    pub const fn running() -> Self {
        Self {
            stoppable: true,
            wait: Duration::ZERO,
            failure: None,
        }
    }

    /// Of a service that was asked to stop. The wait is longer than the
    /// drain, so the manager is there at its end.
    #[must_use]
    #[inline]
    pub const fn stopping() -> Self {
        Self {
            stoppable: false,
            wait: DRAIN_TIMEOUT.saturating_mul(2),
            failure: None,
        }
    }

    /// Of a service that ended with `code`.
    #[must_use]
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

    #[test]
    fn only_a_running_service_can_be_asked_to_stop() {
        assert!(Status::running().stoppable);
        assert!(!Status::stopping().stoppable);
        assert!(!Status::stopped(ExitCode::SUCCESS).stoppable);
    }

    #[test]
    fn the_manager_waits_for_the_drain_alone() {
        assert_eq!(Status::running().wait, Duration::ZERO);
        assert_eq!(Status::stopping().wait, Duration::from_secs(16));
        assert_eq!(Status::stopped(ExitCode::SUCCESS).wait, Duration::ZERO);
    }

    #[test]
    fn the_manager_is_told_of_a_failure() {
        assert_eq!(Status::running().failure, None);
        assert_eq!(Status::stopping().failure, None);
        assert_eq!(Status::stopped(ExitCode::SUCCESS).failure, None);
        assert_eq!(Status::stopped(ExitCode::FAILURE).failure, NonZero::new(1));
    }
}
