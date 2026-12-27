// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! For the draft of #493 alone: what the built server answers on Windows to
//! each kind of name Windows gives a meaning, with no rule for them.
#![cfg(windows)]

#[path = "support/server.rs"]
pub mod server;

use core::{net::SocketAddr, time::Duration};
use std::{
    fs,
    io::{self, Read as _, Write as _},
    net::TcpStream,
    path::Path,
};

use iiif_harness::{
    health,
    local::{spawn, start},
    repository,
};
use tempfile::TempDir;

use crate::server::serve;

/// The names asked for, as a URL has them.
const ASKED: [&str; 14] = [
    "a.tif",
    "NUL",
    "nul.tif",
    "COM1",
    "NUL%20.tif",
    "a.tif.",
    "a.tif%20",
    "a.tif:stream",
    "a.tif::$DATA",
    "C:x",
    "a%3F.tif",
    "dir%2Fa.tif",
    "dir::$INDEX_ALLOCATION%2Fa.tif",
    "A-LONG~1.TIF",
];

/// The files a plain path makes, and the width of each.
const PLAIN: [(&str, &str, u32); 3] = [
    ("a.tif", "gray_plain.jpg", 203),
    ("dir/a.tif", "jp2_palette_twin.png", 128),
    ("a-long-name.tif", "layout_gray_alpha.png", 384),
];

/// The files only a path in the extended form makes, and their widths.
const EXTENDED: [(&str, &str, u32); 4] = [
    ("a.tif.", "lossless_rgb.jpg", 64),
    ("a.tif ", "layout_palette.png", 16),
    ("nul.tif", "layout_gray_twin.png", 512),
    ("NUL", "layout_gray_twin.png", 512),
];

/// The status and the width the server answers for `name`, or what it did
/// in place of an answer, for which it has ten seconds.
fn answer(address: SocketAddr, name: &str) -> io::Result<String> {
    let mut client = TcpStream::connect(address)?;
    client.set_read_timeout(Some(Duration::from_secs(10)))?;
    write!(
        client,
        "GET /iiif/3/{name}/info.json HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
    )?;
    let mut said = String::new();
    client.read_to_string(&mut said)?;
    let status = said.split(' ').nth(1).unwrap_or("no status");
    let width = said
        .split_once("\"width\":")
        .and_then(|(_, rest)| rest.split([',', '}']).next())
        .unwrap_or("-");
    Ok(format!("{status} width {width}"))
}

/// What the server of `root` answers for every name.
fn table(title: &str, root: &Path) -> Result<String, String> {
    let server = start(&spawn, &mut serve(root), health::LIMIT)?;
    let mut lines = format!("table: {title}\n");
    for name in ASKED {
        let said = answer(server.address(), name).unwrap_or_else(|err| format!("no answer: {err}"));
        lines.extend([&format!("table: {name:32} "), said.as_str(), "\n"]);
    }
    Ok(lines)
}

#[test]
fn the_table_of_names() {
    let scratch = TempDir::new().expect("a scratch directory");
    let root = scratch.path();
    fs::create_dir_all(root.join("dir")).expect("a directory");
    let fixtures = repository("tests/fixtures");
    let mut out = io::stdout();
    for (name, master, width) in PLAIN {
        fs::copy(fixtures.join(master), root.join(name)).expect("the master is copied");
        writeln!(out, "table: made \"{name}\", width {width}").expect("it is written");
    }
    let plain = table("plain files alone", root).expect("the server starts");
    out.write_all(plain.as_bytes()).expect("it is written");
    // In the extended form, which takes a name as it is written.
    let extended = root.canonicalize().expect("the root exists");
    for (name, master, width) in EXTENDED {
        let made = fs::copy(fixtures.join(master), extended.join(name))
            .map_or_else(|err| err.to_string(), |_| "yes".to_owned());
        writeln!(out, "table: made \"{name}\", width {width}: {made}").expect("it is written");
    }
    let both = table("with files of those names beside them", root).expect("the server starts");
    out.write_all(both.as_bytes()).expect("it is written");
}
