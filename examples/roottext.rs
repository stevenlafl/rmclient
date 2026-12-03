//! Prints a page's root text items and formats: cargo run --example roottext -- page.rm
fn main() -> anyhow::Result<()> {
    let p = std::env::args().nth(1).expect("path");
    let f = rmclient::lines::File::read(&std::fs::read(p)?)?;
    for b in &f.blocks {
        if let rmclient::lines::BlockBody::RootText(t) = &b.body {
            println!("pos {:?} width {:?} field5 {:?}", t.pos.as_ref().map(|p| p.v), t.width, t.field5.as_ref().map(|f| f.value.as_ref().map(|v| v.value)));
            let tx = t.text.as_ref().unwrap();
            for i in &tx.items.as_ref().unwrap().items {
                println!("item {:?} l {:?} r {:?} del {:?} {:?}", i.id.map(|x| x.to_string()), i.left.map(|x| x.to_string()), i.right.map(|x| x.to_string()), i.deleted_length, i.value.as_ref().map(|v| (v.text.text(), v.format)));
            }
            for e in &tx.formats.as_ref().unwrap().entries {
                println!("fmt {} {:?}", e.char_id, e.format.as_ref().map(|f| (f.style, f.field2, f.field3)));
            }
        }
    }
    Ok(())
}
