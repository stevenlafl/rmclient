//! The `.rm` page conflict check, as the desktop app does it (crdtconflictresolver.cpp
//! FUN_1400ff950, SceneFile compare FUN_140a06fe0, migration compare FUN_140a263e0 in
//! 3.29.0.1804; docs/app/content-merge.md, Pages). Nothing is merged: the side whose page
//! migration ID is newer wins.

use crate::content::{parse_uuid, Preset, Resolution, DEFAULT_AUTHORS};
use crate::lines::{self, MandatoryHeader};

const ZERO: [u8; 16] = [0; 16];

/// What the check reads from each page: the Conversion block's migration ID with its author
/// as UUID bytes, and field 2 (rmscene: is_device). MigrationInfo starts as ID 0, field 2 0,
/// field 3 1 (FUN_140a06fe0); field 3 never changes the outcome.
struct Migration {
    uuid: [u8; 16],
    counter: u64,
    field2: u8,
}

/// The author's UUID as the shared table holds it: a file's Uuid2Index bytes as stored (FUN_1409e9340
/// copies them), the built-in authors in string order (FUN_140a96db0), and the zero UUID for
/// an index the file does not list (as for `.content`, FUN_14086e470).
fn migration(h: &MandatoryHeader) -> Migration {
    let id = h.conversion.id.unwrap_or_default();
    let uuid = match &h.authors {
        Some(a) => a.entries.iter().find(|e| e.index == id.author).map_or(ZERO, |e| e.uuid),
        None => (1..=20)
            .find(|i| *i == id.author)
            .and_then(|i| parse_uuid(DEFAULT_AUTHORS[i as usize - 1]))
            .unwrap_or(ZERO),
    };
    Migration { uuid, counter: id.counter & 0xffff_ffff_ffff, field2: h.conversion.is_device.unwrap_or(0) }
}

/// FUN_140a26050: on equal field 2, whether a's author UUID sorts below b's (FUN_140a977d0,
/// memcmp); otherwise a's field 2.
fn tie(a: &Migration, b: &Migration) -> bool {
    if a.field2 == b.field2 {
        a.uuid < b.uuid
    } else {
        a.field2 != 0
    }
}

/// crdtconflictresolver.cpp resolve for kind 2. Either file's header unreadable or below
/// version 6: the preset ("File versions {} and {}, fallback to {} for {}"). Either mandatory
/// header unreadable, either migration ID empty, or both the same: no resolution.
pub fn resolve(ours: &[u8], theirs: &[u8], preset: Preset) -> Resolution {
    let fallback = match preset {
        Preset::Ours => Resolution::Ours,
        Preset::Theirs => Resolution::Theirs,
    };
    let (Some(vo), Some(vt)) = (lines::header_version(ours), lines::header_version(theirs)) else {
        return fallback;
    };
    if vo < 6 || vt < 6 {
        log::info!("File versions {vo} and {vt}, fallback to {preset:?}");
        return fallback;
    }
    let (Some(ho), Some(ht)) = (lines::mandatory_header(ours), lines::mandatory_header(theirs)) else {
        return Resolution::Unresolved;
    };
    let (o, t) = (migration(&ho), migration(&ht));
    // FUN_140a263e0 and the choice mapping in FUN_1400ff950.
    if o.counter == 0 || t.counter == 0 || (o.uuid == t.uuid && o.counter == t.counter) {
        return Resolution::Unresolved;
    }
    if o.counter < 2 && t.counter < 2 {
        return Resolution::Unresolved;
    }
    if o.counter < t.counter || (o.counter == t.counter && !tie(&o, &t)) {
        Resolution::Theirs
    } else {
        Resolution::Ours
    }
}

#[cfg(test)]
mod tests;
