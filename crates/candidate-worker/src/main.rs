use cadpad_candidate_worker::{MAX_REQUEST_BYTES, Worker};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::PathBuf;

enum LineRead {
    Line(Vec<u8>),
    TooLarge,
}

fn read_line_bounded(reader: &mut impl BufRead) -> std::io::Result<Option<LineRead>> {
    let mut out = Vec::new();
    let mut oversized = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if out.is_empty() && !oversized {
                return Ok(None);
            }
            break;
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let chunk = newline.map_or(available.len(), |index| index);
        if !oversized {
            if out.len() + chunk > MAX_REQUEST_BYTES {
                oversized = true;
                out.clear();
            } else {
                out.extend_from_slice(&available[..chunk]);
            }
        }
        let consumed = newline.map_or(chunk, |index| index + 1);
        reader.consume(consumed);
        if newline.is_some() {
            break;
        }
    }
    if oversized {
        Ok(Some(LineRead::TooLarge))
    } else {
        Ok(Some(LineRead::Line(out)))
    }
}

fn main() {
    let mut cache = String::new();
    let mut generation = String::new();
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        if argument == "--cache" {
            if let Some(value) = args.next() {
                cache = value;
            }
        } else if argument == "--generation" {
            if let Some(value) = args.next() {
                generation = value;
            }
        } else if let Some(value) = argument.strip_prefix("--cache=") {
            cache = value.to_owned();
        } else if let Some(value) = argument.strip_prefix("--generation=") {
            generation = value.to_owned();
        }
    }
    if cache.is_empty() || generation.is_empty() {
        eprintln!("native worker requires --cache and --generation");
        std::process::exit(2);
    }
    let cache = PathBuf::from(cache);
    if let Err(error) = std::fs::create_dir_all(&cache) {
        eprintln!("candidate worker could not create cache directory: {error}");
        std::process::exit(2);
    }

    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    let mut worker = Worker::new(cache, generation);

    loop {
        let next = match read_line_bounded(&mut reader) {
            Ok(next) => next,
            Err(error) => {
                eprintln!("candidate worker read failed: {error}");
                std::process::exit(1);
            }
        };
        let response = match next {
            None => break,
            Some(LineRead::TooLarge) => worker.oversized_response(),
            Some(LineRead::Line(line)) => worker.handle_line(&line),
        };
        let written = serde_json::to_writer(&mut writer, &response)
            .map_err(|error| error.to_string())
            .and_then(|()| writer.write_all(b"\n").map_err(|error| error.to_string()))
            .and_then(|()| writer.flush().map_err(|error| error.to_string()));
        if let Err(error) = written {
            eprintln!("candidate worker write failed: {error}");
            std::process::exit(1);
        }
    }
}
