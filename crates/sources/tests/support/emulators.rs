// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The emulators of the two object stores that are not served in the
//! test's own process: Google Cloud Storage and Azure Blob Storage. Each
//! holds its objects in a bucket, or container, called `masters`.

use core::{error::Error, net::SocketAddr, time::Duration};
use std::{
    fs, io,
    net::TcpListener,
    process::{ChildStdout, Command},
    time::Instant,
};

use bytes::Bytes;
use iiif_harness::{
    health,
    local::{Process, announced, spawn},
};
use iiif_sources::init_tls;
use object_store::{
    ClientOptions,
    azure::{AzureAccessKey, AzureAuthorizer, AzureCredential},
    client::{HttpConnector as _, HttpRequest, HttpRequestBody, ReqwestConnector},
};
use tempfile::TempDir;

/// The account Azurite serves.
const AZURE_ACCOUNT: &str = "devstoreaccount1";
/// The key of that account, which Azurite publishes.
const AZURE_KEY: &str =
    "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";

/// The settings a client reaches a store with, by environment variable.
pub(crate) type Settings = Vec<(&'static str, String)>;

/// A running emulator, stopped when it is dropped.
pub(crate) struct Emulator {
    /// What a client of it is set up with.
    settings: Settings,
    _process: Process,
    /// Its standard output, where that is not what says where it listens.
    /// Held open: a program whose output nobody can read may end.
    _output: Option<ChildStdout>,
}

impl Emulator {
    /// What a client of it is set up with.
    pub(crate) const fn settings(&self) -> &Settings {
        &self.settings
    }
}

/// Start fake-gcs-server, holding `objects` by name.
///
/// # Errors
///
/// As [`gcs_at`].
pub(crate) fn gcs(objects: &[(&str, Bytes)]) -> Result<Emulator, Box<dyn Error>> {
    gcs_at(objects, system_address, health::LIMIT)
}

/// A local address with a port the system picks. Its socket is gone, so
/// another program may be given the port before it is used.
///
/// # Errors
///
/// The system has no port.
pub(crate) fn system_address() -> io::Result<SocketAddr> {
    TcpListener::bind("127.0.0.1:0")?.local_addr()
}

/// Start fake-gcs-server, holding `objects` by name, at the first of
/// `addresses` that it can listen at. It cannot say which port the system
/// picked for it, so it is given one, and another where it ends before it
/// says that it listens.
///
/// # Errors
///
/// It is not installed, or there is no address, or it does not listen at
/// one within `limit`.
pub(crate) fn gcs_at<A>(
    objects: &[(&str, Bytes)],
    mut addresses: A,
    limit: Duration,
) -> Result<Emulator, Box<dyn Error>>
where
    A: FnMut() -> io::Result<SocketAddr>,
{
    // Read by the time it says that it listens.
    let data = TempDir::new()?;
    for (name, bytes) in objects {
        let path = data.path().join("masters").join(name);
        fs::create_dir_all(path.parent().ok_or("an object has a bucket")?)?;
        fs::write(path, bytes)?;
    }
    let started = Instant::now();
    let mut before = String::new();
    loop {
        let address = addresses()?;
        let (log, errors) = io::pipe()?;
        let (process, output) = spawn(
            Command::new("fake-gcs-server")
                .args(["-scheme", "http", "-backend", "memory"])
                .args(["-host", "127.0.0.1", "-port", &address.port().to_string()])
                // The host whose requests name an object by its path.
                .args(["-public-host", &address.to_string()])
                .arg("-data")
                .arg(data.path())
                .stderr(errors),
        )?;
        let left = limit.saturating_sub(started.elapsed());
        match announced(log, gcs_address, left) {
            Ok(listening) => {
                let key = format!(
                    r#"{{"gcs_base_url": "http://{listening}", "disable_oauth": true,
                        "client_email": "", "private_key": "", "private_key_id": ""}}"#
                );
                return Ok(Emulator {
                    settings: vec![("GOOGLE_SERVICE_ACCOUNT_KEY", key)],
                    _process: process,
                    _output: Some(output),
                });
            }
            Err(failure) if started.elapsed() >= limit => {
                return Err(format!("fake-gcs-server: {failure}{before}").into());
            }
            // The last start may be cut off before it says anything.
            Err(failure) => before = format!("\nthe start before it: {failure}"),
        }
    }
}

/// The address that `line` of fake-gcs-server's log states, where it is the
/// one that says it listens.
fn gcs_address(line: &str) -> Option<&str> {
    let (_, after) = line.split_once("server started at http://")?;
    after.strip_suffix('"')
}

/// Start Azurite, holding `objects` by name.
///
/// # Errors
///
/// It is not installed, does not start, or refuses the container or an
/// object.
pub(crate) async fn azure(objects: &[(&str, Bytes)]) -> Result<Emulator, Box<dyn Error>> {
    let (process, output) = spawn(Command::new("azurite-blob").args([
        "--silent",
        "--inMemoryPersistence",
        "--blobHost",
        "127.0.0.1",
        "--blobPort",
        "0",
    ]))?;
    let address = announced(output, azurite_address, health::LIMIT)
        .map_err(|failure| format!("azurite-blob: {failure}"))?;
    let endpoint = format!("http://{address}/{AZURE_ACCOUNT}");
    let settings = vec![
        ("AZURE_STORAGE_ACCOUNT_NAME", AZURE_ACCOUNT.to_owned()),
        ("AZURE_STORAGE_ACCOUNT_KEY", AZURE_KEY.to_owned()),
        ("AZURE_STORAGE_ENDPOINT", endpoint.clone()),
        ("AZURE_ALLOW_HTTP", "true".to_owned()),
    ];
    init_tls();
    create_container(&endpoint).await?;
    for (name, bytes) in objects {
        put_blob(&endpoint, name, bytes.clone()).await?;
    }
    Ok(Emulator {
        settings,
        _process: process,
        _output: None,
    })
}

/// The address that `line` of Azurite's output states, where it is the one
/// that says it listens.
fn azurite_address(line: &str) -> Option<&str> {
    let (_, address) = line.split_once("successfully listens on http://")?;
    Some(address)
}

/// Make the container `masters`, which the store's client cannot do.
///
/// # Errors
///
/// As [`put`].
async fn create_container(endpoint: &str) -> Result<(), Box<dyn Error>> {
    let request = HttpRequest::new(HttpRequestBody::empty());
    put(&format!("{endpoint}/masters?restype=container"), request).await
}

/// Store `bytes` in the container `masters` as `name`, byte for byte. The
/// store's client is what the tests are of, so it has no part in this.
///
/// # Errors
///
/// As [`put`].
async fn put_blob(endpoint: &str, name: &str, bytes: Bytes) -> Result<(), Box<dyn Error>> {
    let encoded: String = name
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect();
    let length = bytes.len();
    let mut request = HttpRequest::new(bytes.into());
    let headers = request.headers_mut();
    headers.insert("x-ms-blob-type", "BlockBlob".parse()?);
    // The signature is over it, so it cannot be left to the client.
    headers.insert("content-length", length.into());
    put(&format!("{endpoint}/masters/{encoded}"), request).await
}

/// Send `request` to Azurite as a signed `PUT` of `uri`.
///
/// # Errors
///
/// The request cannot be made, or Azurite refuses it.
async fn put(uri: &str, mut request: HttpRequest) -> Result<(), Box<dyn Error>> {
    *request.method_mut() = "PUT".parse()?;
    *request.uri_mut() = uri.parse()?;
    let credential = AzureCredential::AccessKey(AzureAccessKey::try_new(AZURE_KEY)?);
    AzureAuthorizer::new(&credential, AZURE_ACCOUNT).try_authorize(&mut request)?;
    let client =
        ReqwestConnector::default().connect(&ClientOptions::new().with_allow_http(true))?;
    let status = client.execute(request).await?.status();
    if status.is_success() {
        Ok(())
    } else {
        Err(format!("azurite-blob refuses a PUT of {uri}: {status}").into())
    }
}
