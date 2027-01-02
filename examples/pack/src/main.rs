//! Compresses the files of a folder with Brotli, for a server to send in
//! their place to whoever can read that:
//!
//!   cargo run --release -- FOLDER
//!
//! `app.wasm` is compressed into `app.wasm.br` beside it. This takes seconds
//! for a large app, which is why it is done once, when the files are built,
//! and not as they are asked for. A file that has not changed since is left
//! alone, and so is one that would not get smaller.

use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

/// What is worth compressing. Pictures are compressed already.
const KINDS: [&str; 8] = ["wasm", "page", "pagec", "js", "css", "json", "svg", "html"];
/// As small as Brotli makes it, and the furthest back it can look.
const QUALITY: i32 = 11;
const WINDOW: i32 = 24;

fn main() -> Result<(), Box<dyn Error>> {
    let folder = std::env::args().nth(1).ok_or("Which folder?")?;
    let mut files = Vec::new();
    list(Path::new(&folder), &mut files)?;
    // The largest take nearly all the time, so each has a thread.
    std::thread::scope(|scope| {
        let each: Vec<_> = files
            .iter()
            .map(|file| scope.spawn(move || pack(file).map_err(|why| (file, why))))
            .collect();
        for one in each {
            if let Err((file, why)) = one.join().expect("compressing does not panic") {
                return Err(format!("{}: {why}", file.display()));
            }
        }
        Ok(())
    })?;
    Ok(())
}

fn list(folder: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            list(&path, files)?;
        } else if path
            .extension()
            .is_some_and(|kind| KINDS.iter().any(|known| kind == *known))
        {
            files.push(path);
        }
    }
    Ok(())
}

fn pack(file: &Path) -> std::io::Result<()> {
    let mut packed = file.as_os_str().to_owned();
    packed.push(".br");
    let packed = PathBuf::from(packed);
    let modified = fs::metadata(file)?.modified()?;
    if fs::metadata(&packed).is_ok_and(|about| about.modified().is_ok_and(|at| at >= modified)) {
        return Ok(());
    }
    let whole = fs::read(file)?;
    let mut small = Vec::new();
    let params = brotli::enc::BrotliEncoderParams {
        quality: QUALITY,
        lgwin: WINDOW,
        size_hint: whole.len(),
        ..Default::default()
    };
    brotli::BrotliCompress(&mut &whole[..], &mut small, &params)?;
    if small.len() < whole.len() {
        // Written beside it and moved over it, so that a write that fails
        // leaves nothing a server would send.
        let partial = packed.with_extension("partial");
        fs::write(&partial, small)?;
        fs::rename(&partial, &packed)
    } else if packed.exists() {
        fs::remove_file(&packed)
    } else {
        Ok(())
    }
}
