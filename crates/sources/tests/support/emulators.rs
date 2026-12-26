// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The emulators of the two object stores that are not served in the
//! test's own process: Google Cloud Storage and Azure Blob Storage. Each
//! holds its objects in a bucket, or container, called `masters`.

use core::{error::Error, net::SocketAddr, str::FromStr as _, time::Duration};
use std::{
    fs,
    io::{BufRead as _, BufReader},
    net::{TcpListener, TcpStream},
    process::{ChildStdout, Command},
    thread,
    time::Instant,
};

use bytes::Bytes;
use iiif_harness::{
    health,
    local::{Process, spawn},
};
use iiif_sources::init_tls;
use object_store::{
    ClientOptions, ObjectStoreExt as _,
    azure::{
        AzureAccessKey, AzureAuthorizer, AzureConfigKey, AzureCredential, MicrosoftAzure,
        MicrosoftAzureBuilder,
    },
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
    /// Held open: a program whose output nobody can read may end.
    _output: BufReader<ChildStdout>,
    /// Where it reads its objects from, if it does. fake-gcs-server takes
    /// connections before it has read them.
    _data: Option<TempDir>,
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
/// It is not installed, or does not answer in time.
pub(crate) fn gcs(objects: &[(&str, Bytes)]) -> Result<Emulator, Box<dyn Error>> {
    let data = TempDir::new()?;
    for (name, bytes) in objects {
        let path = data.path().join("masters").join(name);
        fs::create_dir_all(path.parent().ok_or("an object has a bucket")?)?;
        fs::write(path, bytes)?;
    }
    // It cannot say which port the system picked for it.
    let address = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let (process, output) = spawn(
        Command::new("fake-gcs-server")
            .args(["-scheme", "http", "-backend", "memory"])
            .args(["-host", "127.0.0.1", "-port", &address.port().to_string()])
            // The host whose requests name an object by its path.
            .args(["-public-host", &address.to_string()])
            .arg("-data")
            .arg(data.path()),
    )?;
    let started = Instant::now();
    while let Err(err) = TcpStream::connect(address) {
        if started.elapsed() >= health::LIMIT {
            return Err(format!("fake-gcs-server does not answer: {err}").into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    let key = format!(
        r#"{{"gcs_base_url": "http://{address}", "disable_oauth": true,
            "client_email": "", "private_key": "", "private_key_id": ""}}"#
    );
    Ok(Emulator {
        settings: vec![("GOOGLE_SERVICE_ACCOUNT_KEY", key)],
        _process: process,
        _output: BufReader::new(output),
        _data: Some(data),
    })
}

/// Start Azurite, holding `objects` by name.
///
/// # Errors
///
/// It is not installed, does not start, or refuses the container or an
/// object.
pub(crate) async fn azure(objects: &[(&str, Bytes)]) -> Result<Emulator, Box<dyn Error>> {
    let (process, piped) = spawn(Command::new("azurite-blob").args([
        "--silent",
        "--inMemoryPersistence",
        "--blobHost",
        "127.0.0.1",
        "--blobPort",
        "0",
    ]))?;
    let mut output = BufReader::new(piped);
    let endpoint = format!("http://{}/{AZURE_ACCOUNT}", azurite_address(&mut output)?);
    let settings = vec![
        ("AZURE_STORAGE_ACCOUNT_NAME", AZURE_ACCOUNT.to_owned()),
        ("AZURE_STORAGE_ACCOUNT_KEY", AZURE_KEY.to_owned()),
        ("AZURE_STORAGE_ENDPOINT", endpoint.clone()),
        ("AZURE_ALLOW_HTTP", "true".to_owned()),
    ];
    init_tls();
    create_container(&endpoint).await?;
    let store = azure_store(&settings)?;
    for (name, bytes) in objects {
        store.put(&(*name).into(), bytes.clone().into()).await?;
    }
    Ok(Emulator {
        settings,
        _process: process,
        _output: output,
        _data: None,
    })
}

/// The address Azurite prints once it listens.
///
/// # Errors
///
/// Its output ends before that line.
fn azurite_address(output: &mut BufReader<ChildStdout>) -> Result<SocketAddr, Box<dyn Error>> {
    for read in output.lines() {
        let line = read?;
        if let Some((_, address)) = line.split_once("successfully listens on http://") {
            return Ok(address.parse()?);
        }
    }
    Err("azurite-blob ended before it was listening".into())
}

/// Make the container `masters`, which the store's client cannot do.
///
/// # Errors
///
/// The request cannot be made, or Azurite refuses it.
async fn create_container(endpoint: &str) -> Result<(), Box<dyn Error>> {
    let mut request = HttpRequest::new(HttpRequestBody::empty());
    *request.method_mut() = "PUT".parse()?;
    *request.uri_mut() = format!("{endpoint}/masters?restype=container").parse()?;
    let credential = AzureCredential::AccessKey(AzureAccessKey::try_new(AZURE_KEY)?);
    AzureAuthorizer::new(&credential, AZURE_ACCOUNT).try_authorize(&mut request)?;
    let client =
        ReqwestConnector::default().connect(&ClientOptions::new().with_allow_http(true))?;
    let status = client.execute(request).await?.status();
    if status.is_success() {
        Ok(())
    } else {
        Err(format!("azurite-blob refuses the container: {status}").into())
    }
}

/// The client of the container `masters` that `settings` give.
///
/// # Errors
///
/// A setting is not one of Azure's, or the client cannot be built.
pub(crate) fn azure_store(settings: &Settings) -> object_store::Result<MicrosoftAzure> {
    let mut builder = MicrosoftAzureBuilder::new().with_container_name("masters");
    for (variable, value) in settings {
        let key = AzureConfigKey::from_str(&variable.to_ascii_lowercase())?;
        builder = builder.with_config(key, value);
    }
    builder.build()
}
