// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The built server as a Windows service, installed, started and stopped by
//! the commands `docs/deployment.md` gives. They need an administrator.
#![cfg(windows)]

use core::net::{Ipv4Addr, SocketAddr};
use std::{io, net::TcpListener, path::Path, process::Command};

use iiif_harness::{output, repository};

/// The server binary built from this tree.
const PROGRAM: &str = env!("CARGO_BIN_EXE_iiif-server");

/// Run the PowerShell `script` and return what it prints.
///
/// # Errors
///
/// PowerShell cannot be started, or a command of the script fails.
fn powershell(script: &str) -> Result<String, String> {
    let ran = output(Command::new("powershell").args([
        "-NoProfile",
        "-Command",
        &format!("$ErrorActionPreference = 'Stop'; {script}"),
    ]))?;
    if ran.status.success() {
        Ok(String::from_utf8_lossy(&ran.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&ran.stderr).into_owned())
    }
}

/// A service by its name, stopped and deleted when it is dropped.
struct Installed(&'static str);

impl Installed {
    /// Install the server as the service `name`, to serve `root` at
    /// `address`.
    ///
    /// # Errors
    ///
    /// The service cannot be created.
    fn new(name: &'static str, root: &Path, address: SocketAddr) -> Result<Self, String> {
        powershell(&format!(
            "New-Service -Name {name} -BinaryPathName \
             '\"{PROGRAM}\" serve \"{}\" --bind {address}'",
            root.display()
        ))
        .map(|_| Self(name))
    }

    /// The state the manager has for the service, and the two exit codes:
    /// the system's, and the service's own.
    ///
    /// # Errors
    ///
    /// The manager cannot be asked.
    fn state(&self) -> Result<String, String> {
        powershell(&format!(
            "$service = Get-CimInstance Win32_Service -Filter \"Name='{}'\"; \
             \"$($service.State) $($service.ExitCode) $($service.ServiceSpecificExitCode)\"",
            self.0
        ))
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        // Either fails only where there is nothing left to do.
        drop(powershell(&format!("Stop-Service {}", self.0)));
        drop(output(Command::new("sc.exe").args(["delete", self.0])));
    }
}

/// The source of the server's events, registered until this is dropped.
struct Registered;

impl Registered {
    /// Register the source.
    ///
    /// # Errors
    ///
    /// It is registered already, or cannot be.
    fn new() -> Result<Self, String> {
        powershell("New-EventLog -LogName Application -Source iiif-server").map(|_| Self)
    }
}

impl Drop for Registered {
    fn drop(&mut self) {
        // Fails only where there is nothing left to do.
        drop(powershell("Remove-EventLog -Source iiif-server"));
    }
}

/// An address nothing listens at. A service has no output to say which
/// port it got, so it is given one.
///
/// # Errors
///
/// The system has no port.
fn free_address() -> io::Result<SocketAddr> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()
}

/// Whether a server answers `/healthz` at `address`.
///
/// # Errors
///
/// The probe cannot be started.
fn is_healthy(address: SocketAddr) -> Result<bool, String> {
    output(Command::new(PROGRAM).args(["healthcheck", &address.to_string()]))
        .map(|ran| ran.status.success())
}

#[test]
fn a_service_runs_until_the_manager_stops_it() {
    let address = free_address().expect("a free port");
    let service = Installed::new(
        "iiif-server-test-runs",
        &repository("tests/fixtures"),
        address,
    )
    .expect("the service is installed");
    powershell(&format!("Start-Service {}", service.0)).expect("the service starts");
    assert_eq!(service.state().as_deref(), Ok("Running 0 0"));
    // Asked once: a service that is running listens.
    assert_eq!(is_healthy(address), Ok(true));
    powershell(&format!("Stop-Service {}", service.0)).expect("the service stops");
    assert_eq!(service.state().as_deref(), Ok("Stopped 0 0"));
    assert_eq!(is_healthy(address), Ok(false));
}

/// 1066 is the system's code for an error of the service's own. What the
/// error was is in the event log.
#[test]
fn a_service_that_cannot_serve_does_not_start() {
    let _source = Registered::new().expect("the source is registered");
    let absent = repository("tests/fixtures/absent");
    let service = Installed::new(
        "iiif-server-test-fails",
        &absent,
        free_address().expect("a free port"),
    )
    .expect("the service is installed");
    powershell(&format!("Start-Service {}", service.0)).expect_err("there is no such root");
    assert_eq!(service.state().as_deref(), Ok("Stopped 1066 1"));
    // The other test's service writes under this source too.
    let events =
        powershell("(Get-EventLog -LogName Application -Source iiif-server -Newest 20).Message")
            .expect("the event log has the source");
    let cause = format!("source root {}: ", absent.display());
    assert!(events.contains(&cause), "{events}");
}
