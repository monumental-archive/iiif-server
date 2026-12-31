// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The server binary. hyper 1.x directly on tokio — no web framework; the
//! IIIF grammar in `iiif-core` *is* the router.
//!
//! Near-zero config: `iiif-server serve ./images` just works. The only
//! deployment-varying values are the numeric limits and pool sizing.

extern crate alloc;

use alloc::sync::Arc;
use core::{convert::Infallible, future, ops::ControlFlow, pin::pin};
use std::{
    env,
    io::{self, IsTerminal as _},
    path::Path,
    process::ExitCode,
};

use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use iiif_core::{colour::Engine, info::Limits};
use iiif_server::{
    app::{App, SourceRoot},
    cli::{self, Config, LogFormat},
    metrics::Metrics,
};
use iiif_sources::{BlockCache, LocalRoot, ObjectRoot, store_kind};
use tokio::{
    net::TcpListener,
    sync::{Semaphore, mpsc, watch},
    time::timeout,
};
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

#[cfg(windows)]
mod service;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as platform;
#[cfg(windows)]
use windows as platform;

/// The allocator: mimalloc version 3 with its basic mitigations. musl's
/// malloc contends badly under concurrent decode: on 2026-07-26 the
/// mimalloc crate of that day measured 1.5–2.0× faster
/// (docs/spikes/alloc-bench.md).
#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Resolves when the signal `name` arrives, which `next` waits for. One
/// whose handler cannot be registered never does, and the log says so.
async fn arrival<S>(name: &str, handler: io::Result<S>, next: impl AsyncFnOnce(S) -> Option<()>) {
    match handler {
        Ok(registered) => {
            next(registered).await;
        }
        Err(err) => {
            error!("{name} handler registration failed: {err}");
            future::pending::<()>().await;
        }
    }
}

/// The levels to log at: what `RUST_LOG` says, or `info`.
fn levels() -> EnvFilter {
    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))
}

/// Log to the standard output, in the form `format`.
fn log_to_output(format: LogFormat) {
    let log = tracing_subscriber::fmt().with_env_filter(levels());
    match format {
        LogFormat::Json => log.json().init(),
        LogFormat::Text => {
            if io::stdout().is_terminal() {
                // In colour, unless `NO_COLOR` is set.
                log.init();
            } else {
                log.with_ansi(false).init();
            }
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let config = match cli::run(
        &args,
        |name| env::var(name),
        Path::exists,
        io::stdout().lock(),
        io::stderr().lock(),
    ) {
        ControlFlow::Continue(config) => config,
        ControlFlow::Break(code) => return code,
    };
    platform::run(&config)
}

/// Serve on a runtime of its own until what `stop` makes there resolves, and
/// call `ready` once the server listens. The log says why a server failed.
fn run<S>(config: &Config, stop: impl FnOnce() -> S, ready: impl FnOnce()) -> ExitCode
where
    S: Future<Output = ()>,
{
    let served = config
        .pool
        .runtime()
        .map_err(|err| format!("runtime startup failed: {err}"))
        .and_then(|runtime| {
            let ended = runtime.block_on(serve(config, stop, ready));
            // Dropped, it would wait for a decode that runs, which has had the
            // time it is given.
            runtime.shutdown_background();
            ended
        });
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            error!("{message}");
            ExitCode::FAILURE
        }
    }
}

/// Open the root at `location`, in the backend its form names. An object
/// store's blocks are kept in `cache`.
///
/// # Errors
///
/// `location` is no directory, or no object store a client can be built for.
fn open_root(
    location: &str,
    endpoint: Option<&str>,
    cache: &Arc<BlockCache>,
) -> Result<SourceRoot, String> {
    if store_kind(location)?.is_some() {
        ObjectRoot::new(location, endpoint, Arc::clone(cache)).map(SourceRoot::Object)
    } else {
        LocalRoot::new(Path::new(location))
            .map(SourceRoot::Local)
            .map_err(|err| format!("source root {location}: {err}"))
    }
}

/// Make the stop, bind, call `ready`, serve until the stop resolves, and
/// drain.
///
/// # Errors
///
/// A message describing whichever of bind, root resolution or the
/// accept loop failed.
#[expect(
    clippy::shadow_reuse,
    reason = "the rebindings are per-connection `Arc::clone`s that \
              deliberately keep the name of what they clone."
)]
async fn serve<S>(
    config: &Config,
    stop: impl FnOnce() -> S,
    ready: impl FnOnce(),
) -> Result<(), String>
where
    S: Future<Output = ()>,
{
    // First, so that no server that can be connected to is without its
    // handlers.
    let mut shutdown = pin!(stop());
    let cache = Arc::new(BlockCache::new(config.source_cache));
    let roots = config
        .roots
        .try_map(|location| open_root(location, config.endpoint.as_deref(), &cache))?;
    let admission = Arc::new(Semaphore::new(config.pool.admitted()));
    let app = Arc::new(App {
        roots,
        limits: Limits::new(config.max_width, config.max_height, config.max_area),
        max_decode_pixels: config.max_decode_pixels,
        cache_max_age: config.cache_max_age,
        public_base: config.public_base.clone(),
        admission,
        decode_permits: Arc::new(Semaphore::new(config.pool.workers())),
        pool: config.pool,
        metrics: Arc::new(Metrics::default()),
        colours: Arc::new(Engine::default()),
    });
    let unbound = |err| format!("bind {}: {err}", config.bind);
    let listener = TcpListener::bind(config.bind).await.map_err(unbound)?;
    // Whoever asked for port 0 learns the port here.
    info!(
        "listening on http://{}, serving {} ({} workers, queue {})",
        listener.local_addr().map_err(unbound)?,
        config.roots,
        config.pool.workers(),
        config.pool.queue_depth()
    );
    ready();

    // Shutdown plumbing. `shutdown` fans the stop request out to every live
    // connection; `drain` is a channel nobody sends on — each connection task
    // holds a sender, so the receiver resolving to None means the last one
    // finished. Both are tokio primitives already in the tree.
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (drain_tx, mut drain_rx) = mpsc::channel::<()>(1);

    loop {
        let (stream, _peer) = tokio::select! {
            () = &mut shutdown => {
                info!("shutdown signal received; draining in-flight requests");
                break;
            },
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(err) => {
                    error!("accept: {err}");
                    continue;
                },
            },
        };
        let app = Arc::clone(&app);
        let mut connection_shutdown = shutdown_rx.clone();
        let connection_drain = drain_tx.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req| {
                let app = Arc::clone(&app);
                async move { Ok::<_, Infallible>(app.handle(req).await) }
            });
            let connection = http1::Builder::new().serve_connection(TokioIo::new(stream), service);
            tokio::pin!(connection);
            tokio::select! {
                result = connection.as_mut() => {
                    if let Err(err) = result {
                        // Client disconnects are routine; log at debug level only.
                        tracing::debug!("connection ended: {err}");
                    }
                },
                _ = connection_shutdown.changed() => {
                    // Finish the request in flight, refuse further ones on this
                    // keep-alive connection, then close.
                    connection.as_mut().graceful_shutdown();
                    if let Err(err) = connection.await {
                        tracing::debug!("connection ended during shutdown: {err}");
                    }
                },
            }
            drop(connection_drain);
        });
    }

    // Stop listening first, so nothing new is admitted while we drain.
    drop(listener);
    // A closed receiver means every worker already stopped, which is the
    // outcome this send is asking for.
    #[expect(
        clippy::let_underscore_must_use,
        clippy::let_underscore_untyped,
        reason = "the only error this can return is `SendError`, meaning no \
                  receiver is left — which is the state the send is trying \
                  to reach. `drop()` is refused in turn, because the result \
                  is `Copy` (`dropping_copy_types`)."
    )]
    let _ = shutdown_tx.send(true);
    drop(drain_tx);
    if timeout(config.drain_timeout, drain_rx.recv()).await.is_ok() {
        info!("drained cleanly");
    } else {
        info!(
            "drain timed out after {:?}; exiting anyway",
            config.drain_timeout
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;

    use iiif_harness::repository;

    use super::*;

    #[test]
    fn the_stop_is_made_before_the_server_listens() {
        let root = repository("tests/fixtures");
        let args = [
            "serve",
            root.to_str().expect("a UTF-8 path"),
            "--bind",
            "127.0.0.1:0",
        ]
        .map(str::to_owned);
        let unset = |_: &str| Err(env::VarError::NotPresent);
        let config = cli::run(&args, unset, |_| false, io::sink(), io::sink())
            .continue_value()
            .expect("a server to run");
        let made = Cell::new(false);
        let found = Cell::new(None);
        let ended = run(
            &config,
            || {
                made.set(true);
                future::ready(())
            },
            || found.set(Some(made.get())),
        );
        assert_eq!(found.get(), Some(true));
        assert_eq!(ended, ExitCode::SUCCESS);
    }
}
