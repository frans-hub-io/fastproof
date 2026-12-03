#![no_main]
use bytes::Bytes;
use fastproof_rp::multipart::{Limits, Reader, boundary};

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if data.len() < 2 {
        return;
    }
    let split = (data[0] as usize).min(data.len() - 1);
    let chunk = (data[1] as usize % 64) + 1;
    let (head, body) = data[2..].split_at(split.min(data.len() - 2));
    let ct = String::from_utf8_lossy(head);
    let b = boundary(&format!("multipart/form-data; {ct}")).unwrap_or_else(|| "xyz".into());
    let chunks: Vec<Result<Bytes, std::io::Error>> = body
        .chunks(chunk)
        .map(|c| Ok(Bytes::copy_from_slice(c)))
        .collect();
    let limits = Limits {
        max_parts: 64,
        max_header_bytes: 16 * 1024,
        max_body_bytes: 1024 * 1024,
    };
    let mut r = Reader::new(futures::stream::iter(chunks), &b, limits);
    futures::executor::block_on(async {
        while let Ok(Some(head)) = r.next_part().await {
            let _ = (head.name, head.filename, head.content_type);
            while let Ok(Some(_)) = r.chunk().await {}
        }
    });
    let _ = serde_json::from_slice::<fastproof_rp::model::StartItem>(body);
    let _ = serde_json::from_slice::<fastproof_rp::model::FinishItem>(body);
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) {
        let _ = fastproof_rp::time::parse(&v);
    }
});
