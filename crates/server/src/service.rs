// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The server as a Windows service: what the Service Control Manager asks
//! of a program it starts.

use std::{ffi::OsString, process::ExitCode, sync::OnceLock};

use alloc::sync::Arc;
use iiif_server::{cli::Config, lifecycle::Status};
use tokio::sync::Notify;
use tracing::error;
use tracing_layer_win_eventlog::EventLogLayer;
use tracing_subscriber::{layer::SubscriberExt as _, util::SubscriberInitExt as _};
use windows_service::{
    Error, define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    },
    service_control_handler::{ServiceControlHandlerResult, ServiceStatusHandle, register},
    service_dispatcher,
};

use crate::{levels, log_to_output};

/// The name the manager is answered under, and the source of the events in
/// the Application event log. The manager reads none from a process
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
            log_to_output(config.log_format);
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
    // A service has no standard output, so its log has not the form
    // `log_format` says. One whose events the system refuses still serves.
    tracing_subscriber::registry()
        .with(levels())
        .with(EventLogLayer::new(NAME).ok())
        .init();
    let asked = Arc::new(Notify::new());
    let stop = Arc::clone(&asked);
    let registered = register(NAME, move |control| {
        if matches!(control, ServiceControl::Stop | ServiceControl::Shutdown) {
            stop.notify_one();
            ServiceControlHandlerResult::NoError
        } else if matches!(control, ServiceControl::Interrogate) {
            ServiceControlHandlerResult::NoError
        } else {
            ServiceControlHandlerResult::NotImplemented
        }
    });
    let manager = match registered {
        Ok(manager) => manager,
        Err(err) => {
            error!("the service manager cannot be answered: {err}");
            return;
        }
    };
    let stopping = async || {
        asked.notified().await;
        report(
            manager,
            ServiceState::StopPending,
            Status::stopping(config.drain_timeout),
        );
    };
    let ended = crate::run(config, stopping, || {
        report(manager, ServiceState::Running, Status::running());
    });
    report(manager, ServiceState::Stopped, Status::stopped(ended));
}

/// Tell `manager` that the service is in `state`, and `status` with it.
fn report(manager: ServiceStatusHandle, state: ServiceState, status: Status) {
    let told = manager.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: if status.stoppable {
            ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
        } else {
            ServiceControlAccept::empty()
        },
        exit_code: status.failure.map_or(ServiceExitCode::NO_ERROR, |code| {
            ServiceExitCode::ServiceSpecific(code.get())
        }),
        checkpoint: 0,
        wait_hint: status.wait,
        process_id: None,
    });
    if let Err(err) = told {
        error!("the service manager is not told of {state:?}: {err}");
    }
}
