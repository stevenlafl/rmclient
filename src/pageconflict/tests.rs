use super::*;
use crate::lines::{BlockBody, File};

const A: [u8; 16] = [0x11; 16];
const B: [u8; 16] = [0x22; 16];

fn base() -> File {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/rm");
    File::read(&std::fs::read(dir.join("Lines_v2.rm")).unwrap()).unwrap()
}

/// A page whose Conversion block holds migration ID 1:`counter` by `author` and field 2 `dev`.
fn page(author: [u8; 16], counter: u64, dev: u8) -> Vec<u8> {
    let mut f = base();
    for b in &mut f.blocks {
        match &mut b.body {
            BlockBody::Authors(a) => {
                a.entries.truncate(1);
                a.entries[0].uuid = author;
                a.entries[0].index = 1;
            }
            BlockBody::Conversion(c) => {
                c.id = Some(lines::Id { author: 1, counter });
                c.is_device = Some(dev);
            }
            _ => {}
        }
    }
    f.write()
}

fn r(o: &[u8], t: &[u8]) -> Resolution {
    resolve(o, t, Preset::Theirs)
}

#[test]
fn the_newer_migration_id_wins() {
    assert_eq!(r(&page(A, 2, 1), &page(A, 3, 1)), Resolution::Theirs);
    assert_eq!(r(&page(A, 3, 1), &page(A, 2, 1)), Resolution::Ours);
    assert_eq!(r(&page(A, 1, 1), &page(B, 5, 1)), Resolution::Theirs);
    assert_eq!(r(&page(B, 5, 1), &page(A, 1, 1)), Resolution::Ours);
}

#[test]
fn equal_ids_empty_ids_and_two_first_migrations_are_left_unresolved() {
    // Every rmscene fixture is migration ID 1:1, so this is the usual case.
    let fixtures = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/rm");
    let a = std::fs::read(fixtures.join("Lines_v2.rm")).unwrap();
    let b = std::fs::read(fixtures.join("Lines_v2_updated.rm")).unwrap();
    assert_eq!(r(&a, &b), Resolution::Unresolved);
    assert_eq!(r(&page(A, 4, 1), &page(A, 4, 0)), Resolution::Unresolved);
    assert_eq!(r(&page(A, 0, 1), &page(A, 4, 1)), Resolution::Unresolved);
    assert_eq!(r(&page(A, 4, 1), &page(A, 0, 1)), Resolution::Unresolved);
    assert_eq!(r(&page(A, 1, 1), &page(B, 1, 1)), Resolution::Unresolved);
}

#[test]
fn equal_counters_go_to_field_2_then_the_lower_author() {
    // Field 2 equal: the lower author UUID bytes win.
    assert_eq!(r(&page(A, 4, 1), &page(B, 4, 1)), Resolution::Ours);
    assert_eq!(r(&page(B, 4, 1), &page(A, 4, 1)), Resolution::Theirs);
    // Field 2 differs: the side with it set wins.
    assert_eq!(r(&page(B, 4, 1), &page(A, 4, 0)), Resolution::Ours);
    assert_eq!(r(&page(A, 4, 0), &page(B, 4, 1)), Resolution::Theirs);
}

#[test]
fn unreadable_or_old_headers_take_the_preset_and_broken_blocks_resolve_nothing() {
    let good = page(A, 3, 1);
    let mut v5 = good.clone();
    v5[32] = b'5';
    assert_eq!(r(&v5, &good), Resolution::Theirs);
    assert_eq!(resolve(&good, &v5, Preset::Ours), Resolution::Ours);
    assert_eq!(r(b"not a page", &good), Resolution::Theirs);
    let mut zero = good.clone();
    zero[32] = b'0';
    assert_eq!(r(&good, &zero), Resolution::Theirs);
    // Version 7 is read on; a header cut after the first block is no resolution.
    let mut v7 = page(A, 2, 1);
    v7[32] = b'7';
    assert_eq!(r(&good, &v7), Resolution::Ours);
    assert_eq!(r(&good[..60], &good), Resolution::Unresolved);
}

#[test]
fn the_header_reader_follows_parse_mandatory_header() {
    let good = page(A, 3, 1);
    let h = lines::mandatory_header(&good).unwrap();
    assert_eq!(h.conversion.id, Some(lines::Id { author: 1, counter: 3 }));
    // A Uuid2Index with version and minVersion both 2 fails the read.
    let mut bad = good.clone();
    bad[43 + 5] = 2;
    bad[43 + 6] = 2;
    assert!(lines::mandatory_header(&bad).is_none());
    // No Uuid2Index: the first block is read as Conversion with the built-in authors.
    let f = File::read(&good).unwrap();
    let mut g = f.clone();
    g.blocks.remove(0);
    let h = lines::mandatory_header(&g.write()).unwrap();
    assert!(h.authors.is_none());
    let m = migration(&h);
    assert_eq!(m.uuid, parse_uuid(DEFAULT_AUTHORS[0]).unwrap());
    // Conversion not where it must be.
    let mut g = f.clone();
    g.blocks.swap(1, 2);
    assert!(lines::mandatory_header(&g.write()).is_none());
}

#[test]
fn header_version_reads_like_atoi() {
    let h = |v: &str| {
        let mut b = lines::MAGIC.to_vec();
        b.extend(format!("{v:<11}").bytes());
        lines::header_version(&b)
    };
    assert_eq!(h("6"), Some(6));
    assert_eq!(h(" 12x"), Some(12));
    assert_eq!(h("+7"), Some(7));
    assert_eq!(h("0"), None);
    assert_eq!(h("-3"), None);
    assert_eq!(h("abc"), None);
}

/// Field 3 ("migrated legacy") is read but never decides: FUN_140a263e0's tie branch writes
/// [1, t, 0, t], which the choice mapping in FUN_1400ff950 turns into no resolution.
#[test]
fn field_3_never_changes_the_outcome() {
    let with3 = |author, counter, dev, f3| {
        let mut f = File::read(&page(author, counter, dev)).unwrap();
        for b in &mut f.blocks {
            if let BlockBody::Conversion(c) = &mut b.body {
                c.field3 = Some(f3);
            }
        }
        f.write()
    };
    assert_eq!(r(&with3(A, 1, 1, 1), &with3(B, 1, 1, 0)), Resolution::Unresolved);
    assert_eq!(r(&with3(A, 1, 1, 0), &with3(B, 1, 1, 1)), Resolution::Unresolved);
    assert_eq!(r(&with3(A, 1, 1, 1), &with3(B, 2, 1, 0)), Resolution::Theirs);
    assert_eq!(r(&with3(A, 3, 1, 0), &with3(B, 2, 1, 1)), Resolution::Ours);
}
