//! The baby mobs of an installed game as JSON, for the README's pictures
//! (scripts/screenshots.mjs --game <data folder>): the browser preview has no
//! game to read them from.
//!
//!   cargo run --manifest-path crates/kryoto-mc/Cargo.toml --example mobs -- <data folder> <file.json>

use kryoto_mc::{mobs, paths::Paths};

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let (root, out) = args.next().zip(args.next()).ok_or("Say the launcher's data folder and the file to write.")?;
    let paths = Paths::new(root.into());
    let wanted: Vec<(String, String)> = mobs::available(&paths)?
        .into_iter()
        .filter(|m| !m.mean)
        .filter_map(|m| Some((m.id.to_string(), m.variants.into_iter().next()?)))
        // One this reader cannot read is left out, as the app does.
        .filter(|one| mobs::load(&paths, std::slice::from_ref(one)).is_ok())
        .collect();
    let all = mobs::load(&paths, &wanted)?;
    std::fs::write(&out, serde_json::to_vec(&all).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    println!("{} mobs", all.len());
    Ok(())
}
