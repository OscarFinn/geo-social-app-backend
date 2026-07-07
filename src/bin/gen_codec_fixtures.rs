use backend::map::points_codec::golden::all_fixtures;
use std::fs;
use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let target_dir = PathBuf::from(manifest_dir).join("tests/fixtures/codec");

    fs::create_dir_all(&target_dir)?;

    let fixtures = all_fixtures();
    for fixture in fixtures {
        let bin_path = target_dir.join(format!("{}.bin", fixture.name));
        let json_path = target_dir.join(format!("{}.json", fixture.name));

        fs::write(&bin_path, &fixture.bytes)?;

        let mut json = serde_json::to_string_pretty(&fixture.expected)?;
        json.push('\n');
        fs::write(&json_path, json)?;

        println!("Success writing fixture: {}", fixture.name);
    }
    println!("Success generating codec fixtures");
    Ok(())
}
