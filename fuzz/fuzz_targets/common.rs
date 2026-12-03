use std::path::PathBuf;

use fastproof_ingest::{IngestOptions, NullSink, ingest_path};

pub fn ingest(name: &str, data: &[u8]) {
    let dir = std::env::temp_dir().join(format!("fastproof-fuzz-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path: PathBuf = dir.join(name);
    std::fs::write(&path, data).unwrap();
    let options = IngestOptions {
        file_name: Some(name.to_string()),
        ..IngestOptions::default()
    };
    let mut sink = NullSink::default();
    let _ = ingest_path(&path, &options, &mut sink);
}
