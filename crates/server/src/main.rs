// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The server binary. hyper 1.x directly on tokio — no web framework; the
//! IIIF grammar in `iiif-core` *is* the router.
//!
//! Near-zero config: `iiif-server serve ./images` just works. The only
//! deployment-varying values are the numeric limits and pool sizing.

extern crate alloc;

use alloc::sync::Arc;
use core::{convert::Infallible, future, ops::ControlFlow, time::Duration};
use std::{
    env,
    io::{self, IsTerminal as _},
    path::Path,
    process::ExitCode,
};

use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use iiif_core::info::Limits;
use iiif_server::{
    app::{App, SourceRoot},
    cli::{self, Config},
    metrics::Metrics,
};
use iiif_sources::{BlockCache, LocalRoot, ObjectRoot, store_kind};
use tokio::{
    net::TcpListener,
    signal::{
        ctrl_c,
        unix::{SignalKind, signal},
    },
    sync::{Semaphore, mpsc, watch},
    time::timeout,
};
use tracing::{error, info};

/// Bench-decided allocator (docs/spikes/alloc-bench.md): musl's malloc
/// contends badly under concurrent decode; mimalloc measured ~2×.
#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Ceiling on draining in-flight connections at shutdown.
///
/// Keep-alive means a
/// polite client can otherwise hold a connection open indefinitely, so the
/// drain cannot be unbounded; Docker's default stop timeout is 10s and
/// Kubernetes' default grace period 30s, so this expires first and the exit
/// stays ours rather than becoming a SIGKILL.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(8);

/// Resolves when the process is asked to stop.
///
/// SIGTERM is what orchestrators
/// send, and it matters more than it looks: as PID 1 in a container a process
/// receives no default signal disposition, so an unhandled SIGTERM is ignored
/// outright and every `docker stop` becomes a ten-second wait ending in
/// SIGKILL.
async fn shutdown_signal() {
    #[cfg(unix)]
    let terminate = async {
        match signal(SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(err) => {
                error!("SIGTERM handler registration failed, falling back to SIGINT only: {err}");
                future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    let interrupt = async {
        if let Err(err) = ctrl_c().await {
            error!("interrupt handler registration failed: {err}");
            future::pending::<()>().await;
        }
    };

    tokio::select! {
        () = terminate => {},
        () = interrupt => {},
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
    let log = tracing_subscriber::fmt().with_env_filter(
        tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
    );
    if io::stdout().is_terminal() {
        // In colour, unless `NO_COLOR` is set.
        log.init();
    } else {
        log.with_ansi(false).init();
    }
    let runtime = match config.pool.runtime() {
        Ok(runtime) => runtime,
        Err(err) => {
            error!("runtime startup failed: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(serve(config)) {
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

/// Bind, serve, and drain on shutdown.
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
async fn serve(config: Config) -> Result<(), String> {
    let cache = Arc::new(BlockCache::new(config.source_cache));
    let roots = config
        .roots
        .try_map(|location| open_root(location, config.endpoint.as_deref(), &cache))?;
    let admission = Arc::new(Semaphore::new(config.pool.admitted()));
    let app = Arc::new(App {
        roots,
        limits: Limits::new(config.max_width, config.max_height, config.max_area),
        public_base: config.public_base,
        admission,
        decode_permits: Arc::new(Semaphore::new(config.pool.workers())),
        pool: config.pool,
        metrics: Arc::new(Metrics::default()),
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

    // Shutdown plumbing. `shutdown` fans the stop request out to every live
    // connection; `drain` is a channel nobody sends on — each connection task
    // holds a sender, so the receiver resolving to None means the last one
    // finished. Both are tokio primitives already in the tree.
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (drain_tx, mut drain_rx) = mpsc::channel::<()>(1);

    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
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
    if timeout(DRAIN_TIMEOUT, drain_rx.recv()).await.is_ok() {
        info!("drained cleanly");
    } else {
        info!("drain timed out after {DRAIN_TIMEOUT:?}; exiting anyway");
    }
    Ok(())
}
