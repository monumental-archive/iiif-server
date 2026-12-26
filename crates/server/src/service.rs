// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The server as a Windows service: what the Service Control Manager asks
//! of a program it starts.

use core::time::Duration;
use std::{ffi::OsString, process::ExitCode, sync::OnceLock};

use alloc::sync::Arc;
use iiif_server::cli::Config;
use tokio::sync::Notify;
use tracing::error;
use windows_service::{
    Error, define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    },
    service_control_handler::{ServiceControlHandlerResult, ServiceStatusHandle, register},
    service_dispatcher,
};

use crate::DRAIN_TIMEOUT;

/// The name the manager is answered under. It reads none from a process
/// that is one service, so the service can be installed under any.
const NAME: &str = "iiif-server";

/// The error of a process the manager did not start:
/// `ERROR_FAILED_SERVICE_CONTROLLER_CONNECT`.
const NOT_A_SERVICE: i32 = 1063;

/// What to serve. The manager calls [`service_main`] with nothing of ours.
static CONFIG: OnceLock<Config> = OnceLock::new();

define_windows_service!(ffi_service_main, service_main);

/// Serve as `config` says, as a service, until the manager stops it, and
/// return the process's exit code; or `None`, at once, where the manager
/// did not start this process.
pub(crate) fn run(config: &Config) -> Option<ExitCode> {
    CONFIG.get_or_init(|| config.clone());
    match service_dispatcher::start(NAME, ffi_service_main) {
        // The manager has the service's own exit code.
        Ok(()) => Some(ExitCode::SUCCESS),
        Err(Error::Winapi(err)) if err.raw_os_error() == Some(NOT_A_SERVICE) => None,
        Err(err) => {
            error!("the service manager cannot be answered: {err}");
            Some(ExitCode::FAILURE)
        }
    }
}

/// The service, from its start to its end, on a thread of the manager's.
fn service_main(_arguments: Vec<OsString>) {
    let Some(config) = CONFIG.get() else {
        return;
    };
    let asked = Arc::new(Notify::new());
    let stop = Arc::clone(&asked);
    let registered = register(NAME, move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            stop.notify_one();
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    });
    let manager = match registered {
        Ok(manager) => manager,
        Err(err) => {
            error!("the service manager cannot be answered: {err}");
            return;
        }
    };
    let stopping = async {
        asked.notified().await;
        report(
            manager,
            ServiceState::StopPending,
            ServiceExitCode::NO_ERROR,
        );
    };
    let ended = crate::run(config, stopping, || {
        report(manager, ServiceState::Running, ServiceExitCode::NO_ERROR);
    });
    let exit_code = if ended == ExitCode::SUCCESS {
        ServiceExitCode::NO_ERROR
    } else {
        ServiceExitCode::ServiceSpecific(1)
    };
    report(manager, ServiceState::Stopped, exit_code);
}

/// Tell `manager` that the service is in `state`.
fn report(manager: ServiceStatusHandle, state: ServiceState, exit_code: ServiceExitCode) {
    let told = manager.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: if state == ServiceState::Running {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        },
        exit_code,
        checkpoint: 0,
        // Longer than the drain, so the manager waits for its end.
        wait_hint: if state == ServiceState::StopPending {
            DRAIN_TIMEOUT.saturating_mul(2)
        } else {
            Duration::ZERO
        },
        process_id: None,
    });
    if let Err(err) = told {
        error!("the service manager is not told of {state:?}: {err}");
    }
}
