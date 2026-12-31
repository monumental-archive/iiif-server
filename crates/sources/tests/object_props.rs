// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Property test: a master in an object store reads as the same bytes in
//! memory do, whatever is asked of it and however little is cached.

extern crate alloc;

use alloc::sync::Arc;
use core::{error::Error, mem, time::Duration};
use std::io::{self, Cursor, Read, Seek, SeekFrom};

use bytes::Bytes;
use iiif_core::ident::Identifier;
use iiif_sources::{BlockCache, ObjectMaster, ObjectRoot};
use object_store::{ObjectStoreExt as _, memory::InMemory, path::Path};
use proptest::{collection::vec, prelude::*};
use tokio::runtime::{self, Runtime};

/// Bytes in a block, as the crate's documentation gives it.
const BLOCK: usize = 64 * 1024;

/// One thing a decoder does with a master.
#[derive(Debug, Clone, Copy)]
enum Step {
    /// Move to a position.
    Seek(SeekFrom),
    /// Read this many bytes, or as many as are left.
    Read(usize),
}

/// A seek near a multiple of a block, either side of the object's ends.
fn seek_strategy() -> impl Strategy<Value = SeekFrom> {
    let offset = (-6_i64..=6, -2_i64..=2)
        .prop_map(|(blocks, by)| blocks.saturating_mul(0x1_0000).saturating_add(by));
    prop_oneof![
        (0_u64..=0x6_0000).prop_map(SeekFrom::Start),
        offset.clone().prop_map(SeekFrom::End),
        offset.prop_map(SeekFrom::Current),
    ]
}

fn step_strategy() -> impl Strategy<Value = Step> {
    prop_oneof![
        seek_strategy().prop_map(Step::Seek),
        prop_oneof![0_usize..=16, 0..=5 * BLOCK].prop_map(Step::Read),
    ]
}

/// An object of up to five blocks, no two of its blocks alike.
fn object_strategy() -> impl Strategy<Value = Bytes> {
    (0..=5 * BLOCK).prop_map(|length| {
        (0_u32..)
            .flat_map(|word| word.wrapping_mul(0x9E37_79B1).to_be_bytes())
            .take(length)
            .collect()
    })
}

/// What `step` gives of `reader`: the bytes read, and the position after.
///
/// # Errors
///
/// The kind of the failure, which is all a decoder is promised of one.
fn taken(reader: &mut (impl Read + Seek), step: Step) -> Result<(Vec<u8>, u64), io::ErrorKind> {
    let bytes = match step {
        Step::Seek(to) => reader.seek(to).map(|_| Vec::new()),
        Step::Read(count) => read_up_to(reader, count),
    };
    let position = reader.stream_position();
    bytes
        .and_then(|read| Ok((read, position?)))
        .map_err(|err| err.kind())
}

/// Read `count` bytes, or as many as are left. One `read` may give less, and
/// the reader is then asked again.
///
/// # Errors
///
/// As the reader.
fn read_up_to(reader: &mut impl Read, count: usize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; count];
    let mut rest = bytes.as_mut_slice();
    loop {
        let read = reader.read(rest)?;
        if read == 0 {
            break;
        }
        rest = mem::take(&mut rest).get_mut(read..).unwrap_or_default();
    }
    let read = count.saturating_sub(rest.len());
    bytes.truncate(read);
    Ok(bytes)
}

/// `object`, resolved in a store that holds it alone.
///
/// # Errors
///
/// The store refuses it, or it does not resolve.
fn resolved(
    runtime: &Runtime,
    object: Bytes,
    cache: Arc<BlockCache>,
) -> Result<ObjectMaster, Box<dyn Error>> {
    runtime.block_on(async {
        let store = InMemory::new();
        store.put(&Path::parse("master")?, object.into()).await?;
        let root = ObjectRoot::from_store(Arc::new(store), Path::default(), Duration::MAX, cache);
        Ok(root.resolve(&Identifier::decode("master")?).await?)
    })
}

proptest! {
    #[test]
    fn an_object_reads_as_the_same_bytes_in_memory_do(
        object in object_strategy(),
        blocks in 0_u64..=6,
        steps in vec(step_strategy(), 1..24),
    ) {
        let runtime = runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("the runtime starts");
        let cache = Arc::new(BlockCache::new(blocks.saturating_mul(0x1_0000)));
        let mut master = resolved(&runtime, object.clone(), cache).expect("the object resolves");
        let mut expected = Cursor::new(object);
        for step in steps {
            // Not `prop_assert_eq!`: a failure would print whole blocks.
            prop_assert!(
                taken(&mut master, step) == taken(&mut expected, step),
                "{step:?} differs"
            );
        }
    }
}
