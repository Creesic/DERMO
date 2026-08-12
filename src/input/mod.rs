pub mod csv;

pub use csv::{
    load_csv, load_csv_limited, load_csv_streaming, load_csv_with_progress, ChunkCallback,
    ProgressCallback,
};

use anyhow::Result;
use crate::core::FrMessage;

#[derive(Debug, Clone)]
pub enum InputFormat {
    Csv,
    Unknown,
}

pub fn detect_format(data: &[u8]) -> InputFormat {
    if is_csv(data) {
        InputFormat::Csv
    } else {
        InputFormat::Unknown
    }
}

fn is_csv(data: &[u8]) -> bool {
    if data.len() < 10 {
        return false;
    }
    let sample = std::str::from_utf8(&data[..data.len().min(500)]);
    match sample {
        Ok(text) => text
            .lines()
            .take(5)
            .any(|line| line.chars().filter(|&c| c == ',').count() >= 2),
        Err(_) => false,
    }
}

pub struct FileLimitedResult {
    pub messages: Vec<FrMessage>,
    pub truncated: bool,
    pub total_in_file: Option<usize>,
}

pub fn load_file_limited(path: &str, max_messages: usize) -> Result<FileLimitedResult> {
    let max_messages = max_messages.clamp(1, 100_000);
    let mut f = std::fs::File::open(path)?;
    let mut header = vec![0u8; 1024];
    let n = std::io::Read::read(&mut f, &mut header)?;
    header.truncate(n);
    match detect_format(&header) {
        InputFormat::Csv => {
            let (messages, truncated) = load_csv_limited(path, max_messages)?;
            Ok(FileLimitedResult {
                messages,
                truncated,
                total_in_file: None,
            })
        }
        InputFormat::Unknown => anyhow::bail!("Unknown input format (FlexRay build: CSV only)"),
    }
}

pub fn load_file(path: &str) -> Result<Vec<FrMessage>> {
    load_file_with_progress(path, None)
}

pub fn load_file_with_progress(
    path: &str,
    progress_cb: Option<ProgressCallback>,
) -> Result<Vec<FrMessage>> {
    let mut f = std::fs::File::open(path)?;
    let mut header = vec![0u8; 1024];
    let n = std::io::Read::read(&mut f, &mut header)?;
    header.truncate(n);
    match detect_format(&header) {
        InputFormat::Csv => load_csv_with_progress(path, progress_cb),
        InputFormat::Unknown => anyhow::bail!("Unknown input format (FlexRay build: CSV only)"),
    }
}

pub fn load_file_streaming(
    path: &str,
    chunk_cb: ChunkCallback,
    progress_cb: Option<ProgressCallback>,
) -> Result<()> {
    load_csv_streaming(path, chunk_cb, progress_cb)
}
