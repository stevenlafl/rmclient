//! Writes a page with image items for scripts/document-shot.sh images: a picture placed
//! twice (once turned 15 degrees) and an item whose table entry names a file that is not
//! there, which draws the missing-image placeholder.
//!   image_page <out.rm> <picture file name> <missing file name>
use rmclient::images::{page_with, placed};

fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (k1, k2) = ([1u8; 16], [2u8; 16]);
    let table = [(k1, a[2].clone()), (k2, a[3].clone())];
    let items = [
        placed(k1, (-250.0, 450.0), 600.0, 400.0, 0.0),
        placed(k1, (250.0, 1000.0), 500.0, 333.0, 15.0),
        placed(k2, (0.0, 1500.0), 400.0, 300.0, 0.0),
    ];
    std::fs::write(&a[1], page_with(&table, &items))?;
    Ok(())
}
